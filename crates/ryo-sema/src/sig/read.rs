//! Reads one entry: finds what only the manifest can write, blanks it, has
//! the rest parsed, and compares the tree with what was found.

use super::error::{SignatureError, SignatureErrorKind as K};
use super::library::Signatures;
use super::scan::{Parts, Scan, Token, bars, closing, parts};
use super::signature::{
    Bound, BoundWord, DefinitionNode, Member, Origin, Signature, SignatureParam, TypeDefinition,
    TypeParam,
};
use super::types::{Answer, Scope, Types};
use ryo_base::{FileId, SourceDb, TextRange};
use ryo_sig::{Definition, Function, Implementation, Module, ParamForm, Type};
use ryo_syntax::ast::{self, AstElement, AstNode};
use ryo_syntax::kinds::SyntaxKind;
use ryo_syntax::parse::{Parse, decl};
use ryo_syntax::tree::{GreenTree, SyntaxNode};
use std::sync::LazyLock;

/// What stands before a signature in the text given to the parser.
const BEFORE: &str = "fn f";

/// What stands after it.
const AFTER: &str = " {}";

/// The white space that can stand in an entry line.
const BLANKS: [char; 2] = [' ', '\t'];

/// The file that the parser is told its text is. Its diagnostics need one,
/// and only a database makes one; no diagnostic leaves this module.
static FILE: LazyLock<FileId> = LazyLock::new(|| {
    SourceDb::new()
        .add("std.sig", "")
        .expect("an empty database takes an empty file")
});

/// The first fault found so far, in the order of the text. Of two at one
/// place the one noted first stands.
#[derive(Default)]
struct Faults(Option<(TextRange, K)>);

impl Faults {
    fn note(&mut self, range: TextRange, kind: K) {
        if self
            .0
            .as_ref()
            .is_none_or(|(first, _)| range.start() < first.start())
        {
            self.0 = Some((range, kind));
        }
    }

    /// `value`, unless a fault was noted or there is none.
    fn or<T>(
        self,
        module: &Module<'_>,
        whole: TextRange,
        value: Option<T>,
    ) -> Result<T, SignatureError> {
        match (self.0, value) {
            (None, Some(value)) => Ok(value),
            (Some((range, kind)), _) => Err(SignatureError::new(module, range, kind)),
            // A tree without the parts of its text, and no fault: the parser
            // reports one whenever it leaves a part out.
            (None, None) => Err(SignatureError::new(module, whole, K::OtherSplit)),
        }
    }
}

/// The first diagnostic of `parse`: its place in the parsed text, and the
/// fault that it is.
fn first_fault(parse: &Parse) -> Option<(TextRange, K)> {
    let first = parse.diagnostics.iter().min_by_key(|d| d.span().start())?;
    let kind = K::Syntax {
        rule: first.rule(),
        message: first.message().into(),
    };
    Some((first.span().range, kind))
}

/// Whether the parser, whose first fault is at byte `at`, found a bar there
/// that makes a choice inside another type: one after a type, or in the place
/// of one. A bar that the parser cannot read in an expression makes none, and
/// one that it can read, in a default or a pattern, is no fault.
fn divides_types(root: &SyntaxNode, at: u32) -> bool {
    let bar = root.token_at_offset(at).filter(|token| {
        token.text_range().start() == at
            && matches!(token.kind(), SyntaxKind::PIPE | SyntaxKind::PIPE_PIPE)
    });
    // The parser puts it into an ERROR node, with what it skips after it.
    let Some(error) = bar.map(|bar| bar.parent()) else {
        return false;
    };
    let Some(around) = error.parent().filter(|_| error.kind() == SyntaxKind::ERROR) else {
        return false;
    };
    let before = || error.prev_sibling_or_token()?.into_node();
    match around.kind() {
        SyntaxKind::LIST_TYPE
        | SyntaxKind::TYPE_ATOM
        | SyntaxKind::FN_TYPE
        | SyntaxKind::TYPE_ARGS => true,
        SyntaxKind::RECORD_TYPE => before()
            .and_then(ast::Field::cast)
            .is_some_and(|field| field.colon().is_some() && field.eq().is_none()),
        SyntaxKind::TYPE_PROJ => before()
            .and_then(ast::TprojNode::cast)
            .is_some_and(|entry| entry.spread().is_some()),
        _ => false,
    }
}

/// The range of `len` bytes from `at` bytes after `base`.
fn part(base: u32, at: usize, len: usize) -> TextRange {
    // The length of a manifest file fits in a u32: `ryo-sig` checks it.
    TextRange::at(base + at as u32, len as u32)
}

/// The text given to the parser: the signature in its wrapper. Every change
/// keeps its length.
struct Wrapped<'l> {
    text: Vec<u8>,
    signature: &'l str,
    origin: Origin,
}

impl<'l> Wrapped<'l> {
    fn new(signature: &'l str, base: u32) -> Wrapped<'l> {
        let text = [BEFORE, signature, AFTER].concat().into_bytes();
        let origin = Origin {
            base,
            lead: BEFORE.len() as u32,
            len: signature.len() as u32,
        };
        Wrapped {
            text,
            signature,
            origin,
        }
    }

    /// Puts spaces in the place of `range` of the manifest.
    fn blank(&mut self, range: TextRange) {
        self.text[self.origin.to_tree(range).to_usize()].fill(b' ');
    }

    /// Puts the signature's own text back into the place of `range`.
    fn restore(&mut self, range: TextRange) {
        let base = self.origin.base as usize;
        let written =
            &self.signature.as_bytes()[range.start() as usize - base..range.end() as usize - base];
        self.text[self.origin.to_tree(range).to_usize()].copy_from_slice(written);
    }

    /// Has the text parsed, and notes its first comment and what the parser
    /// reports first.
    fn read(&self, faults: &mut Faults) -> Tree {
        // Whole characters are blanked and restored, so nothing is lost and
        // nothing copied.
        let parse = decl::parse(&String::from_utf8_lossy(&self.text), *FILE);
        let root = parse.syntax();
        let comment = comment(&root);
        if let Some(range) = comment {
            faults.note(self.origin.to_manifest(range), K::Comment);
        }
        let mut sound = comment.map_or(u32::MAX, TextRange::start);
        if let Some((mut range, mut kind)) = first_fault(&parse) {
            sound = sound.min(range.start());
            if divides_types(&root, range.start()) {
                range = TextRange::at(range.start(), 1);
                kind = K::ChoiceInsideType;
            }
            faults.note(self.origin.to_manifest(range), kind);
        }
        let first = ast::Program::cast(root.clone())
            .and_then(|program| program.items().next())
            .and_then(|item| item.declaration());
        let declaration = match first {
            Some(ast::Declaration::FnDecl(declaration)) => Some(declaration),
            _ => None,
        };
        Tree {
            green: parse.tree,
            root,
            declaration,
            sound,
        }
    }
}

/// What the parser made of a [`Wrapped`] signature.
struct Tree {
    green: GreenTree,
    root: SyntaxNode,
    /// The declaration that the text begins with, if it is a function.
    declaration: Option<ast::FnDecl>,
    /// Where the first comment or the first fault that the parser found
    /// stands, or `u32::MAX`. It reads from the left, so the parts of the
    /// tree that end before are what the text says, and the others may be
    /// anything.
    sound: u32,
}

impl Tree {
    /// The parameters that the tree has.
    fn params(&self) -> impl Iterator<Item = ast::Param> + use<> {
        let params = self.declaration.as_ref().and_then(ast::FnDecl::params);
        params.into_iter().flat_map(|p| p.params())
    }
}

/// A parameter that the tree has.
struct Kept {
    /// Its index among all parameters.
    index: usize,
    /// The place of its node: the parameter without its `var`, and without
    /// the later members of its choice if they stand at its end.
    node: TextRange,
    /// The place of its type, or of the first member of its choice.
    ty: TextRange,
    /// Its type, if that is a choice of two members or more that may stand
    /// there.
    choice: Option<Choice>,
}

/// A choice in the text: its place, and those of its members without the
/// empty ones.
struct Choice {
    range: TextRange,
    members: Vec<TextRange>,
}

impl Choice {
    /// Leaves of the choice only the member `at` to the parser.
    fn show(&self, member: usize, wrapped: &mut Wrapped<'_>) {
        wrapped.blank(self.range);
        if let Some(range) = self.members.get(member) {
            wrapped.restore(*range);
        }
    }
}

/// Reads the signature of `function`, an entry of `module`.
pub(super) fn signature<'l>(
    library: &Signatures<'l>,
    module: &'l Module<'l>,
    function: &'l Function<'l>,
) -> Result<Signature<'l>, SignatureError> {
    // The name does not reach the parser, so it is judged here.
    let name = function.name();
    if SyntaxKind::reserved_word(name).is_some() {
        let end = function.name_range().end();
        let range = TextRange::new(end - name.len() as u32, end);
        let kind = K::ReservedFunctionName { name: name.into() };
        return Err(SignatureError::new(module, range, kind));
    }

    let whole = function.signature_range();
    let mut faults = Faults::default();
    let mut wrapped = Wrapped::new(function.signature(), whole.start());
    let type_params = type_params(&mut wrapped, &mut faults);
    let (mut params, kept) =
        self::params(module, function, &type_params, &mut wrapped, &mut faults);
    let result = function.result_range();
    // The parser ends the declaration at such a bar.
    if let Some(at) = bars(&module.text()[result.to_usize()]).next() {
        faults.note(part(result.start(), at, 1), K::ChoiceInsideType);
    }

    let tree = wrapped.read(&mut faults);
    let origin = wrapped.origin;
    compare(&tree, &kept, result, origin, &mut faults);
    for (node, kept) in tree.params().zip(&kept) {
        params[kept.index].node = Some(node);
    }
    let mut types = Types::new(library);
    let scope = Scope::Signature(&type_params);
    for (nth, kept) in kept.iter().enumerate() {
        if let Some(choice) = &kept.choice {
            params[kept.index].members = members(
                &mut types,
                scope,
                &mut wrapped,
                &tree,
                nth,
                choice,
                &mut faults,
            );
        }
    }

    let result = tree.declaration.as_ref().and_then(ast::FnDecl::ret);
    let read = tree
        .declaration
        .zip(result)
        .map(|(declaration, result)| Signature {
            tree: tree.green,
            origin,
            declaration,
            type_params,
            params,
            result,
        });
    faults.or(module, whole, read)
}

/// Reads the list of type parameters that the signature may begin with, and
/// blanks their bounds.
fn type_params<'l>(wrapped: &mut Wrapped<'l>, faults: &mut Faults) -> Vec<TypeParam<'l>> {
    let mut found: Vec<TypeParam<'l>> = Vec::new();
    let signature = wrapped.signature;
    let base = wrapped.origin.base;
    if !signature.starts_with('<') {
        return found;
    }
    // Without its brackets, from byte 1 of the signature on.
    let list = &signature[1..closing(signature)];
    let commas = Scan::new(list)
        .filter(|(_, depth, token)| *depth == 0 && *token == Token::Comma)
        .map(|(at, ..)| at);
    let mut start = 0;
    for end in commas.chain([list.len()]) {
        let at = |offset: usize, len: usize| part(base, 1 + offset, len);
        let item = &list[start..end];
        let written = item.trim_matches(BLANKS);
        if written.is_empty() {
            faults.note(at(end, 1), K::MissingTypeParameter);
            start = end + 1;
            continue;
        }
        let spaces = item.len() - item.trim_start_matches(BLANKS).len();
        let from = start + spaces;
        if start == 0 && spaces > 0 {
            faults.note(at(0, spaces), K::TypeParameterSpacing);
        } else if start > 0 && &item[..spaces] != " " {
            faults.note(at(start - 1, 1), K::TypeParameterSpacing);
        }
        if from + written.len() < end {
            let spaces = end - from - written.len();
            faults.note(at(from + written.len(), spaces), K::TypeParameterSpacing);
        }

        let (named, bound) = match written.split_once(':') {
            Some((named, bound)) => (named, Some(bound)),
            None => (written, None),
        };
        let name = named.trim_end_matches(BLANKS);
        let range = at(from, name.len());
        if name.len() < named.len() {
            let spaces = named.len() - name.len();
            faults.note(at(from + name.len(), spaces), K::TypeParameterSpacing);
        }
        if name.is_empty() {
            faults.note(at(from, 1), K::MissingTypeParameter);
        } else if !is_upper_name(name) {
            faults.note(range, K::TypeParameterName { found: name.into() });
        } else if found.iter().any(|t| t.name == name) {
            faults.note(range, K::DuplicateTypeParameter { name: name.into() });
        }
        let bound = bound.and_then(|text| {
            let colon = from + named.len();
            wrapped.blank(at(from + name.len(), end - from - name.len()));
            self::bound(text, at(colon, 1), faults)
        });
        found.push(TypeParam { name, range, bound });
        start = end + 1;
    }
    found
}

/// Reads a bound: `text`, all that follows the `:` at `colon`.
fn bound(text: &str, colon: TextRange, faults: &mut Faults) -> Option<Bound> {
    let written = text.trim_start_matches(BLANKS);
    let spaces = text.len() - written.len();
    let at = |offset: usize, len: usize| part(colon.end(), offset, len);
    if !written.is_empty() && &text[..spaces] != " " {
        faults.note(colon, K::TypeParameterSpacing);
    }
    let word_len = written
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(written.len());
    let Some(word) = BoundWord::from_name(&written[..word_len]) else {
        let kind = K::UnknownBound {
            found: written.into(),
        };
        faults.note(at(spaces, written.len()), kind);
        return None;
    };
    if word_len < written.len() {
        faults.note(
            at(spaces + word_len, written.len() - word_len),
            K::SecondBound,
        );
    }
    Some(Bound {
        word,
        range: at(spaces, word_len),
    })
}

/// `[A-Z][A-Za-z0-9]*`, as `UPPER` of the grammar (§2.4).
fn is_upper_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_uppercase())
        && name.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// Reads the parameters as far as their text says what they are, and blanks
/// what the parser is not to see. Returns them without their nodes, and those
/// that the tree will have.
fn params<'l>(
    module: &'l Module<'l>,
    function: &'l Function<'l>,
    type_params: &[TypeParam<'l>],
    wrapped: &mut Wrapped<'l>,
    faults: &mut Faults,
) -> (Vec<SignatureParam<'l>>, Vec<Kept>) {
    let split = function.params();
    let in_prelude = function.implementation() == Implementation::Prelude;
    let mut params: Vec<SignatureParam<'l>> = Vec::with_capacity(split.len());
    let mut kept: Vec<Kept> = Vec::with_capacity(split.len());
    let mut jobs = 0;
    for (index, param) in split.iter().enumerate() {
        let (range, form) = (param.range, param.form);
        let text = &module.text()[range.to_usize()];
        let at = |offset: usize, len: usize| part(range.start(), offset, len);
        if in_prelude && form != ParamForm::Ordinary {
            faults.note(range, K::FormInPrelude { form });
        }
        let mut read = SignatureParam {
            form,
            range,
            name: None,
            name_range: None,
            node: None,
            members: Vec::new(),
            type_argument: None,
        };
        if matches!(form, ParamForm::JobRest | ParamForm::ContextRest) {
            if form == ParamForm::JobRest && jobs != 1 {
                faults.note(range, K::JobArguments { jobs });
            }
            wrapped.blank(range);
            params.push(read);
            continue;
        }

        let of = parts(text, form == ParamForm::UpdatedReceiver);
        let name = &text[of.name..of.name_end];
        let name_range = at(of.name, name.len());
        if SyntaxKind::reserved_word(name).is_some() {
            faults.note(name_range, K::ReservedParameterName { name: name.into() });
        }
        if params.iter().any(|p| p.name == Some(name)) {
            faults.note(name_range, K::DuplicateParameter { name: name.into() });
        }
        read.name = Some(name);
        read.name_range = Some(name_range);

        let ty = &text[of.ty..of.ty_end];
        let special = match form {
            ParamForm::Job => true,
            ParamForm::TypeArgument => {
                read.type_argument = type_argument(ty, at(of.ty, ty.len()), type_params, faults);
                true
            }
            _ => misused(ty, range, of, faults),
        };
        if special {
            jobs += usize::from(form == ParamForm::Job);
            wrapped.blank(range);
        } else {
            let ty = at(of.ty, ty.len());
            if form == ParamForm::UpdatedReceiver {
                wrapped.blank(at(0, of.name));
            }
            let choice = choice(&module.text()[ty.to_usize()], ty, index == 0, faults);
            if let Some(choice) = &choice {
                choice.show(0, wrapped);
            }
            // What the parser sees of the type.
            let first = choice.as_ref().and_then(|c| c.members.first());
            let seen = first.copied().unwrap_or(ty);
            let end = if of.default { range.end() } else { seen.end() };
            kept.push(Kept {
                index,
                node: TextRange::new(range.start() + of.name as u32, end),
                ty: seen,
                // At the first parameter none may stand: its members are not
                // looked at.
                choice: choice.filter(|c| index > 0 && c.members.len() > 1),
            });
        }
        params.push(read);
    }

    // A comma goes with each parameter that was blanked: what is left has one
    // before every parameter but the first.
    let mut before = false;
    let mut kept_indexes = kept.iter().map(|k| k.index).peekable();
    for (index, param) in split.iter().enumerate() {
        before |= kept_indexes.next_if_eq(&index).is_some();
        let after = kept_indexes.peek() == Some(&(index + 1));
        if index + 1 < split.len() && !(before && after) {
            wrapped.blank(TextRange::at(param.range.end(), 1));
        }
    }
    (params, kept)
}

/// The type parameter that `type<X>`, the text of `range`, names: its index.
fn type_argument(
    ty: &str,
    range: TextRange,
    type_params: &[TypeParam<'_>],
    faults: &mut Faults,
) -> Option<usize> {
    let open = "type<".len();
    let name = ty.get(open..ty.len() - 1)?;
    let index = type_params.iter().position(|t| t.name == name);
    if index.is_none() {
        let kind = K::UnknownTypeArgument { found: name.into() };
        faults.note(part(range.start(), open, name.len()), kind);
    }
    index
}

/// Whether `ty`, the type of a parameter that `ryo-sig` took for an ordinary
/// one, begins as a job or a type argument; notes what makes it neither.
fn misused(ty: &str, param: TextRange, of: Parts, faults: &mut Faults) -> bool {
    let range = part(param.start(), of.ty, param.len() as usize - of.ty);
    if ty.trim_end_matches('?') == "job" {
        faults.note(range, K::JobNotAlone);
        return true;
    }
    let Some(list) = ty.strip_prefix("type").filter(|t| t.starts_with('<')) else {
        return false;
    };
    let close = closing(list);
    if of.default || close + 1 < list.len() {
        faults.note(range, K::TypeArgumentNotAlone);
    } else {
        // Alone, with something in it that is no upper-case name.
        let found = &list[1..close];
        let kind = K::UnknownTypeArgument {
            found: found.into(),
        };
        faults.note(
            part(param.start(), of.ty + "type<".len(), found.len()),
            kind,
        );
    }
    true
}

/// Finds the choice that `ty`, a parameter's type at `range`, may be. A `|`
/// inside brackets makes none; if it stands between types, the parser refuses
/// it ([`divides_types`]).
fn choice(ty: &str, range: TextRange, first: bool, faults: &mut Faults) -> Option<Choice> {
    let at = |offset: usize, len: usize| part(range.start(), offset, len);
    let first_bar = bars(ty).next()?;
    if first {
        faults.note(at(first_bar, 1), K::ChoiceAtFirstParameter);
    }
    let mut members = Vec::new();
    let mut start = 0;
    for end in bars(ty).chain([ty.len()]) {
        let segment = &ty[start..end];
        let written = segment.trim_matches(BLANKS);
        let last = end == ty.len();
        if written.is_empty() {
            // The type's text neither begins nor ends with white space, so
            // the last segment is empty only just after a `|`.
            let bar = if last { start - 1 } else { end };
            faults.note(at(bar, 1), K::MissingMember);
        } else {
            let from = start + segment.len() - segment.trim_start_matches(BLANKS).len();
            let to = from + written.len();
            if start > 0 && &ty[start..from] != " " {
                faults.note(at(start - 1, 1), K::ChoiceSpacing);
            }
            if !last && &ty[to..end] != " " {
                faults.note(at(end, 1), K::ChoiceSpacing);
            }
            members.push(at(from, written.len()));
        }
        start = end + 1;
    }
    Some(Choice { range, members })
}

/// Reads the members of a choice, and judges them. The choice is the type of
/// the parameter `nth` among those of `tree`, which has the first member. The
/// last member stays in the text: the next choice is read beside it.
fn members<'l>(
    types: &mut Types<'_, 'l>,
    scope: Scope<'_, 'l>,
    wrapped: &mut Wrapped<'_>,
    tree: &Tree,
    nth: usize,
    choice: &Choice,
    faults: &mut Faults,
) -> Vec<Member> {
    let origin = wrapped.origin;
    let mut members = Vec::with_capacity(choice.members.len());
    let mut found = Vec::with_capacity(choice.members.len());
    for (i, &range) in choice.members.iter().enumerate() {
        let further;
        let tree = if i == 0 {
            tree
        } else {
            choice.show(i, wrapped);
            further = wrapped.read(faults);
            &further
        };
        if origin.to_tree(range).end() > tree.sound {
            continue;
        }
        let ty = tree.params().nth(nth).and_then(|param| param.ty());
        let Some(ty) =
            ty.filter(|ty| origin.to_manifest(ty.syntax_element().text_range()) == range)
        else {
            faults.note(range, K::OtherSplit);
            continue;
        };
        let member = types.lower(&ty, scope);
        if let Err(kind) = types.held(member) {
            faults.note(range, kind);
        } else {
            let mut answers = found.iter().map(|&earlier| types.same(earlier, member));
            match answers.find(|answer| *answer != Answer::Different) {
                Some(Answer::Same) => faults.note(range, K::RepeatedMember),
                Some(_) => faults.note(range, K::UndecidedMember),
                None => found.push(member),
            }
        }
        members.push(Member { ty, range });
    }
    members
}

/// The first comment of the text, if there is one, up to its end.
fn comment(root: &SyntaxNode) -> Option<TextRange> {
    // Rare enough to look at the text first. A `//` in a string is none.
    if !root.full_text().contains("//") {
        return None;
    }
    // A gap holds white space and comments only.
    root.tokens().find_map(|token| {
        let at = token.gap().find("//")?;
        let gap = token.gap_range();
        Some(TextRange::new(gap.start() + at as u32, gap.end()))
    })
}

/// Compares the tree with the split, as far as the parser found no fault: the
/// same parameters, types and result, and nothing after them.
fn compare(tree: &Tree, kept: &[Kept], result: TextRange, origin: Origin, faults: &mut Faults) {
    let mut params = tree.params();
    for kept in kept {
        let param = params.next();
        if origin.to_tree(kept.node).end() > tree.sound {
            return;
        }
        // The two places are enough: a default that only one of the two
        // readings has moves the end of the type or of the parameter.
        let same = param.is_some_and(|param| {
            let ty = param.ty().map(|ty| ty.syntax_element().text_range());
            origin.to_manifest(param.syntax().text_range()) == kept.node
                && ty.map(|ty| origin.to_manifest(ty)) == Some(kept.ty)
        });
        if !same {
            faults.note(kept.node, K::OtherSplit);
        }
    }
    let declaration = tree.declaration.as_ref();
    let Some(ret) = declaration.and_then(ast::FnDecl::ret) else {
        return;
    };
    let ret = ret.syntax_element().text_range();
    if ret.end() > tree.sound {
        return;
    }
    // After the same parameters both readings stand at one `)`, with nothing
    // but blanks before it. So the tree has no further parameter, and the
    // result is the same in every text known; that nothing else is returned
    // in silence rests on this line.
    if origin.to_manifest(ret).start() != result.start() {
        faults.note(result, K::OtherSplit);
    } else {
        after(&tree.root, ret.end(), origin, faults);
    }
}

/// Notes the first thing after byte `end` of the tree's text, before the end
/// of the entry's own, that is no white space and no comment. If the parser's
/// first fault is there too, that was noted before, and stands.
fn after(root: &SyntaxNode, end: u32, origin: Origin, faults: &mut Faults) {
    // Nearly every entry ends with its last node: nothing to walk for.
    if end >= origin.tree_end() {
        return;
    }
    let next = root
        .tokens()
        .map(|token| token.text_range())
        .find(|range| range.start() >= end && !range.is_empty());
    if let Some(next) = next.filter(|next| next.start() < origin.tree_end()) {
        let rest = TextRange::new(next.start(), origin.tree_end());
        faults.note(origin.to_manifest(rest), K::TextAfterEntry);
    }
}

/// Reads the declaration of `entry`, a type of `module`; `None` if it is
/// opaque.
pub(super) fn definition(
    module: &Module<'_>,
    entry: &Type<'_>,
) -> Option<Result<TypeDefinition, SignatureError>> {
    if matches!(entry.definition(), Definition::Opaque(_)) {
        return None;
    }
    let whole = entry.declaration_range();
    let origin = Origin {
        base: whole.start(),
        lead: 0,
        len: whole.len(),
    };
    let parse = decl::parse(entry.declaration(), *FILE);
    let root = parse.syntax();
    let mut faults = Faults::default();
    let mut sound = u32::MAX;
    if let Some((range, kind)) = first_fault(&parse) {
        sound = range.start();
        faults.note(origin.to_manifest(range), kind);
    }
    let declaration = ast::Program::cast(root.clone())
        .and_then(|p| p.items().next())
        .and_then(|item| item.declaration());
    if let Some(declaration) = &declaration {
        let end = declaration.syntax().text_range().end();
        if end <= sound {
            after(&root, end, origin, &mut faults);
        }
    }
    // `ryo-sig` tells the sorts apart by the word that the line begins with,
    // and by the `=` or `{` after the name, as the grammar does.
    let node = declaration.and_then(|declaration| match declaration {
        ast::Declaration::TypeDecl(d) => Some(DefinitionNode::Type(d)),
        ast::Declaration::EnumDecl(d) => Some(DefinitionNode::Enum(d)),
        ast::Declaration::ErrorDecl(d) => Some(DefinitionNode::Error(d)),
        _ => None,
    });
    let tree = parse.tree;
    let read = node.map(|node| TypeDefinition { tree, origin, node });
    Some(faults.or(module, whole, read))
}
