//! Parameters and rows: values in PostgreSQL's binary format, each with the
//! type code (OID) of its PostgreSQL type.
//!
//! The contract carries bytes, never decoded values: encoding a Ryo value
//! into those bytes and decoding them back belongs to the codecs of T-PG-02
//! and to the generated decoders of the data runtime (T-DR-03), which write
//! straight into a turn's region. [`Params`] and [`Rows`] each keep their
//! bytes in one buffer with an index beside it, so building a statement's
//! parameters or receiving a result costs a few allocations however many
//! values there are.

use std::fmt;
use std::sync::Arc;

/// The type code of a PostgreSQL type: its OID in `pg_type`.
///
/// The constants are the built-in types the storage table of §17.8 and the
/// runtime's own tables use, with their array types. The OIDs of built-in
/// types are fixed by PostgreSQL across versions; a test of the live suite
/// checks every constant against the server's `pg_type`. Any other type
/// (one a hand-written statement returns) is simply its OID.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct TypeOid(pub u32);

impl TypeOid {
    /// `0`: no type given. Allowed only as a hint to
    /// [`Database::describe`](crate::api::Database::describe), where the
    /// server infers the type; a statement that is executed needs every
    /// parameter type ([`FlightError::UnspecifiedParamType`](crate::api::FlightError::UnspecifiedParamType)).
    pub const UNSPECIFIED: TypeOid = TypeOid(0);
    /// `boolean`.
    pub const BOOL: TypeOid = TypeOid(16);
    /// `bytea`.
    pub const BYTEA: TypeOid = TypeOid(17);
    /// `"char"`.
    pub const CHAR: TypeOid = TypeOid(18);
    /// `name`.
    pub const NAME: TypeOid = TypeOid(19);
    /// `bigint`.
    pub const INT8: TypeOid = TypeOid(20);
    /// `smallint`.
    pub const INT2: TypeOid = TypeOid(21);
    /// `integer`.
    pub const INT4: TypeOid = TypeOid(23);
    /// `text`.
    pub const TEXT: TypeOid = TypeOid(25);
    /// `oid`.
    pub const OID: TypeOid = TypeOid(26);
    /// `json`.
    pub const JSON: TypeOid = TypeOid(114);
    /// `real`.
    pub const FLOAT4: TypeOid = TypeOid(700);
    /// `double precision`.
    pub const FLOAT8: TypeOid = TypeOid(701);
    /// `character varying`.
    pub const VARCHAR: TypeOid = TypeOid(1043);
    /// `date`.
    pub const DATE: TypeOid = TypeOid(1082);
    /// `timestamp` (without time zone).
    pub const TIMESTAMP: TypeOid = TypeOid(1114);
    /// `timestamptz`.
    pub const TIMESTAMPTZ: TypeOid = TypeOid(1184);
    /// `interval`.
    pub const INTERVAL: TypeOid = TypeOid(1186);
    /// `numeric`.
    pub const NUMERIC: TypeOid = TypeOid(1700);
    /// `void` (the result of `pg_notify`).
    pub const VOID: TypeOid = TypeOid(2278);
    /// `uuid`.
    pub const UUID: TypeOid = TypeOid(2950);
    /// `jsonb`.
    pub const JSONB: TypeOid = TypeOid(3802);
    /// `boolean[]`.
    pub const BOOL_ARRAY: TypeOid = TypeOid(1000);
    /// `bytea[]`.
    pub const BYTEA_ARRAY: TypeOid = TypeOid(1001);
    /// `integer[]`.
    pub const INT4_ARRAY: TypeOid = TypeOid(1007);
    /// `text[]`.
    pub const TEXT_ARRAY: TypeOid = TypeOid(1009);
    /// `bigint[]`.
    pub const INT8_ARRAY: TypeOid = TypeOid(1016);
    /// `double precision[]`.
    pub const FLOAT8_ARRAY: TypeOid = TypeOid(1022);
    /// `date[]`.
    pub const DATE_ARRAY: TypeOid = TypeOid(1182);
    /// `timestamptz[]`.
    pub const TIMESTAMPTZ_ARRAY: TypeOid = TypeOid(1185);
    /// `numeric[]`.
    pub const NUMERIC_ARRAY: TypeOid = TypeOid(1231);
    /// `uuid[]`.
    pub const UUID_ARRAY: TypeOid = TypeOid(2951);
    /// `jsonb[]`.
    pub const JSONB_ARRAY: TypeOid = TypeOid(3807);
}

impl fmt::Debug for TypeOid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "oid:{}", self.0)
    }
}

/// One parameter or column value as the contract carries it: a type code
/// and the value's bytes in binary format, or `None` for SQL `NULL`.
///
/// `NULL` and a zero-length value are different: `Some(&[])` is an empty
/// `text` or `bytea`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Param<'a> {
    /// The PostgreSQL type of the value.
    pub ty: TypeOid,
    /// The value in binary format; `None` is `NULL`.
    pub value: Option<&'a [u8]>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Slot {
    ty: TypeOid,
    start: usize,
    len: usize,
    null: bool,
}

/// The parameters of one statement, in order (`$1`, `$2`, …).
///
/// Values are appended to one byte buffer; [`Params::clear`] keeps the
/// allocations for reuse. Lengths are not limited here: a
/// [`Flight`](crate::api::Flight) checks them against the protocol's limits
/// when the parameters are bound to a statement.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Params {
    bytes: Vec<u8>,
    slots: Vec<Slot>,
}

impl Params {
    /// No parameters.
    pub fn new() -> Params {
        Params::default()
    }

    /// No parameters, with room for `params` values of `bytes` bytes in all.
    pub fn with_capacity(params: usize, bytes: usize) -> Params {
        Params {
            bytes: Vec::with_capacity(bytes),
            slots: Vec::with_capacity(params),
        }
    }

    /// Appends a value, or `NULL` when `value` is `None`.
    pub fn push(&mut self, ty: TypeOid, value: Option<&[u8]>) -> &mut Params {
        match value {
            Some(bytes) => self.push_with(ty, |out| out.extend_from_slice(bytes)),
            None => self.push_null(ty),
        }
    }

    /// Appends `NULL` of type `ty`.
    pub fn push_null(&mut self, ty: TypeOid) -> &mut Params {
        self.slots.push(Slot {
            ty,
            start: self.bytes.len(),
            len: 0,
            null: true,
        });
        self
    }

    /// Appends a value that `encode` writes in place at the end of the
    /// buffer (it must only append). This is how a codec encodes without an
    /// intermediate allocation.
    pub fn push_with(&mut self, ty: TypeOid, encode: impl FnOnce(&mut Vec<u8>)) -> &mut Params {
        let start = self.bytes.len();
        encode(&mut self.bytes);
        assert!(
            self.bytes.len() >= start,
            "Params::push_with: the encoder removed bytes it did not write"
        );
        self.slots.push(Slot {
            ty,
            start,
            len: self.bytes.len() - start,
            null: false,
        });
        self
    }

    /// The number of parameters.
    pub fn len(&self) -> usize {
        self.slots.len()
    }

    /// Whether there are none.
    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    /// The `index`th parameter (from 0), if there is one.
    pub fn get(&self, index: usize) -> Option<Param<'_>> {
        self.slots.get(index).map(|slot| self.param(slot))
    }

    /// The parameters in order.
    pub fn iter(&self) -> impl ExactSizeIterator<Item = Param<'_>> + '_ {
        self.slots.iter().map(|slot| self.param(slot))
    }

    /// The total length of the values' bytes.
    pub fn byte_len(&self) -> usize {
        self.bytes.len()
    }

    /// Removes every parameter, keeping the allocations.
    pub fn clear(&mut self) {
        self.bytes.clear();
        self.slots.clear();
    }

    fn param(&self, slot: &Slot) -> Param<'_> {
        Param {
            ty: slot.ty,
            value: (!slot.null).then(|| &self.bytes[slot.start..slot.start + slot.len]),
        }
    }

    /// Appends every parameter of `other`, in order.
    pub(crate) fn extend_from(&mut self, other: &Params) {
        let base = self.bytes.len();
        self.bytes.extend_from_slice(&other.bytes);
        self.slots.extend(other.slots.iter().map(|slot| Slot {
            start: slot.start + base,
            ..*slot
        }));
    }

    /// The parameters `range` as a view.
    pub(crate) fn view(&self, range: std::ops::Range<usize>) -> ParamsView<'_> {
        ParamsView {
            params: self,
            start: range.start,
            end: range.end,
        }
    }
}

impl fmt::Debug for Params {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.iter().map(ShowParam)).finish()
    }
}

/// The parameters of one statement step of a flight (see
/// [`StepView::Execute`](crate::api::StepView::Execute)).
#[derive(Clone, Copy)]
pub struct ParamsView<'a> {
    params: &'a Params,
    start: usize,
    end: usize,
}

impl<'a> ParamsView<'a> {
    /// The number of parameters.
    pub fn len(&self) -> usize {
        self.end - self.start
    }

    /// Whether there are none.
    pub fn is_empty(&self) -> bool {
        self.end == self.start
    }

    /// The `index`th parameter (from 0), if there is one.
    pub fn get(&self, index: usize) -> Option<Param<'a>> {
        let slot = self.params.slots[self.start..self.end].get(index)?;
        Some(self.params.param(slot))
    }

    /// The parameters in order.
    pub fn iter(&self) -> impl ExactSizeIterator<Item = Param<'a>> + 'a {
        let params = self.params;
        params.slots[self.start..self.end]
            .iter()
            .map(move |slot| params.param(slot))
    }
}

impl fmt::Debug for ParamsView<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.iter().map(ShowParam)).finish()
    }
}

/// Debug form of a value: type and up to 32 bytes in hex.
struct ShowParam<'a>(Param<'a>);

impl fmt::Debug for ShowParam<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}=", self.0.ty)?;
        show_value(f, self.0.value)
    }
}

pub(crate) fn show_value(f: &mut fmt::Formatter<'_>, value: Option<&[u8]>) -> fmt::Result {
    const SHOWN: usize = 32;
    match value {
        None => f.write_str("NULL"),
        Some(bytes) => {
            f.write_str("x")?;
            for b in bytes.iter().take(SHOWN) {
                write!(f, "{b:02x}")?;
            }
            if bytes.len() > SHOWN {
                write!(f, "…({} bytes)", bytes.len())?;
            }
            Ok(())
        }
    }
}

/// A column of a result, as the server describes it (a field of
/// `RowDescription`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Column {
    name: Box<str>,
    ty: TypeOid,
    type_modifier: i32,
    table_oid: u32,
    column_number: i16,
}

impl Column {
    /// A column named `name` of type `ty`, with no type modifier and no
    /// table of origin.
    pub fn new(name: impl Into<Box<str>>, ty: TypeOid) -> Column {
        Column {
            name: name.into(),
            ty,
            type_modifier: -1,
            table_oid: 0,
            column_number: 0,
        }
    }

    /// Sets the type modifier (`atttypmod`: for `numeric(p, s)`, the
    /// precision and scale; `-1` for none).
    pub fn with_type_modifier(mut self, type_modifier: i32) -> Column {
        self.type_modifier = type_modifier;
        self
    }

    /// Sets the table column the value comes from: the table's OID and the
    /// column's attribute number. The server sends `0` for both when the
    /// value is computed.
    pub fn with_origin(mut self, table_oid: u32, column_number: i16) -> Column {
        self.table_oid = table_oid;
        self.column_number = column_number;
        self
    }

    /// The column's name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The column's type.
    pub fn ty(&self) -> TypeOid {
        self.ty
    }

    /// The type modifier; `-1` for none.
    pub fn type_modifier(&self) -> i32 {
        self.type_modifier
    }

    /// The OID of the table the value comes from, if it comes from one.
    pub fn table_oid(&self) -> Option<u32> {
        (self.table_oid != 0).then_some(self.table_oid)
    }

    /// The attribute number of the table column, if the value comes from one.
    pub fn column_number(&self) -> Option<i16> {
        (self.column_number != 0).then_some(self.column_number)
    }
}

/// Why a row could not be added to [`Rows`]. The rows are unchanged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RowsError {
    /// The row has a different number of values from the columns.
    ColumnCount {
        /// The number of columns.
        expected: usize,
        /// The number of values in the row.
        found: usize,
    },
    /// The bytes are not a well-formed `DataRow` body.
    Malformed,
    /// The result would exceed 4 GiB of value bytes.
    TooLarge,
}

impl fmt::Display for RowsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RowsError::ColumnCount { expected, found } => {
                write!(f, "a row of {found} values for {expected} columns")
            }
            RowsError::Malformed => f.write_str("a malformed DataRow"),
            RowsError::TooLarge => f.write_str("a result larger than 4 GiB"),
        }
    }
}

impl std::error::Error for RowsError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Cell {
    start: u32,
    /// Negative for `NULL`.
    len: i32,
}

thread_local! {
    /// The column list of every result without columns made on this thread.
    /// One per thread, so that the reference counts of the results of a
    /// worker (a thread with its own executor, plan ch. 4.7) stay on that
    /// worker's core instead of one cache line shared by every worker.
    static NO_COLUMNS: Arc<[Column]> = Arc::from(Vec::new());
}

/// The rows of one statement's result: the columns, and every value of every
/// row in one byte buffer.
///
/// A [`Row`] is a view; reading a value is an index into the cell table,
/// `O(1)`. Adding a row validates it completely, so a decoder never sees a
/// malformed value boundary. Value bytes are limited to 4 GiB per result.
///
/// An implementation that cannot hold a result ([`RowsError::TooLarge`],
/// say) stops reading the reply, closes the connection, and reports
/// [`ConnectionLost`](crate::api::ErrorKind::ConnectionLost) at the
/// statement's step. The rule of [`Failure`](crate::api::Failure) then
/// applies: the steps from that one were not answered in full, so they are
/// in doubt (on the shared lane, so is the statement's implicit commit). No
/// SQLSTATE is made up for it: a server error would say that no later step
/// ran.
#[derive(Clone, PartialEq, Eq)]
pub struct Rows {
    columns: Arc<[Column]>,
    data: Vec<u8>,
    cells: Vec<Cell>,
    rows: usize,
}

impl Rows {
    /// No rows, of the given columns. The columns of a prepared statement are
    /// shared by every result through the `Arc`; an implementation keeps
    /// them per connection, so that the counts stay with the worker that
    /// owns it.
    pub fn new(columns: Arc<[Column]>) -> Rows {
        Rows {
            columns,
            data: Vec::new(),
            cells: Vec::new(),
            rows: 0,
        }
    }

    /// No columns and no rows: the result of a statement that returns no
    /// rows (`NoData`). The empty column list is shared within the calling
    /// thread, not across threads.
    pub fn empty() -> Rows {
        Rows::new(NO_COLUMNS.with(Arc::clone))
    }

    /// The columns.
    pub fn columns(&self) -> &[Column] {
        &self.columns
    }

    /// The shared column list.
    pub fn columns_arc(&self) -> &Arc<[Column]> {
        &self.columns
    }

    /// The number of rows.
    pub fn len(&self) -> usize {
        self.rows
    }

    /// Whether there are no rows.
    pub fn is_empty(&self) -> bool {
        self.rows == 0
    }

    /// The total length of the values' bytes.
    pub fn byte_len(&self) -> usize {
        self.data.len()
    }

    /// The `index`th row (from 0), if there is one.
    pub fn row(&self, index: usize) -> Option<Row<'_>> {
        (index < self.rows).then(|| self.row_unchecked(index))
    }

    /// The rows in order.
    pub fn iter(&self) -> impl ExactSizeIterator<Item = Row<'_>> + '_ {
        (0..self.rows).map(|index| self.row_unchecked(index))
    }

    fn row_unchecked(&self, index: usize) -> Row<'_> {
        let width = self.columns.len();
        Row {
            columns: &self.columns,
            data: &self.data,
            cells: &self.cells[index * width..(index + 1) * width],
        }
    }

    /// Appends a row of exactly one value for each column (`None` is `NULL`).
    pub fn push_row<'v>(
        &mut self,
        values: impl IntoIterator<Item = Option<&'v [u8]>>,
    ) -> Result<(), RowsError> {
        let (data_mark, cell_mark) = (self.data.len(), self.cells.len());
        let mut found = 0;
        let mut outcome = Ok(());
        for value in values {
            found += 1;
            if found > self.columns.len() {
                continue;
            }
            if let Err(error) = self.push_cell(value) {
                outcome = Err(error);
                break;
            }
        }
        if outcome.is_ok() && found != self.columns.len() {
            outcome = Err(RowsError::ColumnCount {
                expected: self.columns.len(),
                found,
            });
        }
        self.finish_row(outcome, data_mark, cell_mark)
    }

    /// Appends a row from the body of a `DataRow` message as it arrives on
    /// the wire: a 16-bit count, then for each value a 32-bit length (`-1`
    /// for `NULL`) and that many bytes, all big-endian. The count must equal
    /// the number of columns and the body must end exactly after the last
    /// value.
    pub fn push_data_row(&mut self, body: &[u8]) -> Result<(), RowsError> {
        let (data_mark, cell_mark) = (self.data.len(), self.cells.len());
        let outcome = self.parse_data_row(body);
        self.finish_row(outcome, data_mark, cell_mark)
    }

    fn parse_data_row(&mut self, body: &[u8]) -> Result<(), RowsError> {
        let (count, mut rest) = body.split_first_chunk::<2>().ok_or(RowsError::Malformed)?;
        let count = usize::from(u16::from_be_bytes(*count));
        if count != self.columns.len() {
            return Err(RowsError::ColumnCount {
                expected: self.columns.len(),
                found: count,
            });
        }
        for _ in 0..count {
            let (len, tail) = rest.split_first_chunk::<4>().ok_or(RowsError::Malformed)?;
            let len = i32::from_be_bytes(*len);
            rest = tail;
            if len == -1 {
                self.push_cell(None)?;
            } else {
                let len = usize::try_from(len).map_err(|_| RowsError::Malformed)?;
                if len > rest.len() {
                    return Err(RowsError::Malformed);
                }
                let (value, tail) = rest.split_at(len);
                self.push_cell(Some(value))?;
                rest = tail;
            }
        }
        if rest.is_empty() {
            Ok(())
        } else {
            Err(RowsError::Malformed)
        }
    }

    fn push_cell(&mut self, value: Option<&[u8]>) -> Result<(), RowsError> {
        let start = u32::try_from(self.data.len()).map_err(|_| RowsError::TooLarge)?;
        let len = match value {
            None => -1,
            Some(bytes) => {
                let end = self.data.len() + bytes.len();
                if u32::try_from(end).is_err() {
                    return Err(RowsError::TooLarge);
                }
                let len = i32::try_from(bytes.len()).map_err(|_| RowsError::TooLarge)?;
                self.data.extend_from_slice(bytes);
                len
            }
        };
        self.cells.push(Cell { start, len });
        Ok(())
    }

    fn finish_row(
        &mut self,
        outcome: Result<(), RowsError>,
        data_mark: usize,
        cell_mark: usize,
    ) -> Result<(), RowsError> {
        match outcome {
            Ok(()) => self.rows += 1,
            Err(_) => {
                self.data.truncate(data_mark);
                self.cells.truncate(cell_mark);
            }
        }
        outcome
    }
}

impl fmt::Debug for Rows {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Rows")
            .field("columns", &self.columns)
            .field("rows", &self.iter().collect::<Vec<_>>())
            .finish()
    }
}

/// One row of a [`Rows`].
#[derive(Clone, Copy)]
pub struct Row<'a> {
    columns: &'a [Column],
    data: &'a [u8],
    cells: &'a [Cell],
}

impl<'a> Row<'a> {
    /// The number of values (the number of columns).
    pub fn len(&self) -> usize {
        self.cells.len()
    }

    /// Whether the row has no values (a result with no columns).
    pub fn is_empty(&self) -> bool {
        self.cells.is_empty()
    }

    /// The `index`th value in binary format; `None` is `NULL`.
    ///
    /// # Panics
    ///
    /// If `index` is not less than [`Row::len`], as slice indexing does.
    pub fn get(&self, index: usize) -> Option<&'a [u8]> {
        let cell = self.cells[index];
        let start = cell.start as usize;
        usize::try_from(cell.len)
            .ok()
            .map(|len| &self.data[start..start + len])
    }

    /// Whether the `index`th value is `NULL`. Panics as [`Row::get`] does.
    pub fn is_null(&self, index: usize) -> bool {
        self.cells[index].len < 0
    }

    /// The type of the `index`th value. Panics as [`Row::get`] does.
    pub fn ty(&self, index: usize) -> TypeOid {
        self.columns[index].ty
    }

    /// The values in order.
    pub fn iter(&self) -> impl ExactSizeIterator<Item = Option<&'a [u8]>> + 'a {
        let row = *self;
        (0..row.len()).map(move |index| row.get(index))
    }
}

impl fmt::Debug for Row<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        struct Value<'a>(Option<&'a [u8]>);
        impl fmt::Debug for Value<'_> {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                show_value(f, self.0)
            }
        }
        f.debug_list().entries(self.iter().map(Value)).finish()
    }
}

/// The outcome of one statement that ran: its rows (none, with no columns,
/// for a statement that returns no rows) and the count of its command tag.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatementResult {
    rows: Rows,
    affected: Option<u64>,
}

impl StatementResult {
    /// A result of `rows` whose command tag carried the count `affected`.
    pub fn new(rows: Rows, affected: Option<u64>) -> StatementResult {
        StatementResult { rows, affected }
    }

    /// The rows.
    pub fn rows(&self) -> &Rows {
        &self.rows
    }

    /// The rows, by value.
    pub fn into_rows(self) -> Rows {
        self.rows
    }

    /// The count of the command tag: rows inserted, updated, deleted,
    /// merged, selected, copied, fetched or moved. `None` for a command
    /// whose tag has no count (and for an empty query).
    pub fn affected(&self) -> Option<u64> {
        self.affected
    }

    /// The count of a `CommandComplete` tag: the last word of `INSERT 0 n`,
    /// `UPDATE n`, `DELETE n`, `MERGE n`, `SELECT n`, `COPY n`, `FETCH n` and
    /// `MOVE n`; `None` for any other tag.
    pub fn affected_from_tag(tag: &str) -> Option<u64> {
        let mut words = tag.split(' ');
        let verb = words.next()?;
        let counted = matches!(
            verb,
            "INSERT" | "UPDATE" | "DELETE" | "MERGE" | "SELECT" | "COPY" | "FETCH" | "MOVE"
        );
        if !counted {
            return None;
        }
        if verb == "INSERT" {
            // `INSERT oid rows`: the oid is always 0.
            words.next()?;
        }
        let rows = words.next()?;
        if words.next().is_some() {
            return None;
        }
        rows.parse().ok()
    }
}

/// A statement described without being run: the types of its parameters
/// as the server resolved them, and its result columns, `None` when it
/// returns no rows (`NoData`). Used for the checks of §20.3.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Description {
    params: Box<[TypeOid]>,
    columns: Option<Arc<[Column]>>,
}

impl Description {
    /// A description with these parameter types and columns.
    pub fn new(params: impl Into<Box<[TypeOid]>>, columns: Option<Arc<[Column]>>) -> Description {
        Description {
            params: params.into(),
            columns,
        }
    }

    /// The parameter types, as the server resolved them.
    pub fn params(&self) -> &[TypeOid] {
        &self.params
    }

    /// The result columns; `None` when the statement returns no rows.
    pub fn columns(&self) -> Option<&Arc<[Column]>> {
        self.columns.as_ref()
    }
}
