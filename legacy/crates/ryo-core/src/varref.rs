#[derive(Clone, Copy, Debug)]
pub enum VarRef {
    Local(u16),
    Global,
}
