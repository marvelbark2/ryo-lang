//! The `require` lines of a table, for which the lowering has a function that no
//! node leads to yet.

use super::{library, lowering, program};
use ryo_ir::image::ImageBuilder;
use ryo_ir::lir::builder::FuncBuilder;
use ryo_ir::lir::func::{FuncKind, Pos};
use ryo_ir::lir::id::SourceId;
use ryo_ir::lir::inst::Inst;
use ryo_ir::lir::rules::Env;
use ryo_ir::lir::wire::List;
use ryo_ir::lower::call::{close, functions};
use ryo_ir::lower::expr::State;
use ryo_ir::lower::fail::{Defers, require_of_table};
use ryo_ir::lower::{Cx, Lowering};
use ryo_sema::calls::{Calls, Unit};
use ryo_sema::hir::BodyId;
use std::collections::HashMap;

const TEXT: &str = r#"fn checked(first: bool, second: bool) { }

fn told(first: bool, second: bool) -> str {
  { checked(first, second) "both hold" } catch {
    Invalid(errors, status) => "{status}|{errors.len()}|{errors[0].field}|{errors[0].code}|{errors[0].message}",
  }
}
"#;

/// A program whose function `checked` is as whoever writes a row will make it: it
/// asks for one line after the other.
pub fn image() -> ImageBuilder {
    let fixture = program("rows", TEXT);
    let library = library(&fixture);
    let calls = Calls::new(&fixture.program, &library);
    let mut image = ImageBuilder::new([0; 32]);
    let mut whole = lowering(&fixture, &calls, &mut image);
    functions(&mut whole).expect("functions");
    let mut bodies = fixture.program.bodies().iter();
    let checked = bodies.find(|(_, body)| body.params.len() == 2);
    write(&mut whole, checked.expect("a body").0);
    close(&mut whole).expect("plans");
    assert_eq!(whole.missing, []);
    image
}

fn write(whole: &mut Lowering<'_, '_>, id: BodyId) {
    let func = whole.funcs[&Unit::Body(id)];
    let signature = whole.image.signature(func).expect("a signature").clone();
    let body = whole.calls.program().body(id);
    let place = Pos::new(SourceId(0), 0, 0);
    let kind = FuncKind::Function;
    let code = FuncBuilder::new(&*whole.image, "checked", kind, place, signature);
    let mut cx = Cx {
        whole,
        id,
        body,
        lambda: None,
        func: code,
        locals: HashMap::new(),
        handler: None,
        defers: Defers::default(),
        state: State::of(body),
    };
    for (n, message) in ["the first", "the second"].into_iter().enumerate() {
        let holds = cx.func.param(n as u32);
        require_of_table(&mut cx, holds, message, body.span);
    }
    cx.emit(Inst::Return {
        values: List::EMPTY,
    });
    let Cx {
        whole, func: code, ..
    } = cx;
    let done = code.finish(&*whole.image).expect("a function");
    whole.image.define(func, done);
}
