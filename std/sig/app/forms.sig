prelude forms

# Showing a form, and showing it again after a mistake (§15.2, §15.3, §14.6).
# T-WR-06 binds them.
#
# Where a field's name is a literal, the record must have it. T-WB-05 checks
# that by the entry's name (SFI-79).

/// The form as a visitor first sees it. A field with a default starts with
/// that, if it can be written as text (§24.2).
fn Form.empty<T: record>(t: type<T>) -> Form<T>
    effects none
    errors none
    native std_forms_form_empty

# That `value` has no field which `T` lacks is T-WB-05's check (SFI-79).
/// The form for changing something that exists: its fields start with what
/// `value` holds, which need not be all of them.
fn Form.of<T: record, V: record>(t: type<T>, value: V) -> Form<T>
    effects none
    errors none
    native std_forms_form_of

/// What to put in a field's input: the text that came with the form, or `""`.
/// A password typed before does not come back, nor does a file: for a `secret`
/// and an Upload it is always `""`.
fn value<T>(f: Form<T>, name: str) -> str
    effects none
    errors none
    native std_forms_value

/// What to tell the visitor about one field. Under the name `""` stands what
/// concerns no field in particular.
fn errors<T>(f: Form<T>, name: str) -> [str]
    effects none
    errors none
    native std_forms_errors

/// Whether the form was sent back because of a mistake.
fn has_errors<T>(f: Form<T>) -> bool
    effects none
    errors none
    native std_forms_has_errors

/// All that is wrong, each with its field and its code (§24.6), for a page that
/// lays it out in its own way.
fn field_errors<T>(f: Form<T>) -> [FieldError]
    effects none
    errors none
    native std_forms_field_errors

# SFI-181: §15.3(5) lets a use add attributes of the input, and no parameter
# form says that. `attributes` is the manifest's, with its name, its type and
# its default: whatever attributes a use has beside the others, in its order.
# T-WB-04 fills it and a program may not name it. A `null` leaves an attribute
# out, and a flag attribute (Annex B.3) that has any text is written as its bare
# name.
/// One field of a form, complete: label, input, and the messages if it was
/// rejected. `type` is that of the input, or `textarea`. The browser is told
/// the limits that the field's type sets, so it can complain before the server
/// does.
fn Field<T>(form: Form<T>, name: str, label: str, type: str = "text", attributes: [{ name: str, value: str? }] = []) -> html
    effects none
    errors none
    native std_forms_field
