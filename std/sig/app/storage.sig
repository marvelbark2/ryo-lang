module std.storage

# Files that the application keeps (§26.12). T-OT-04 binds them.
#
# Every function throws Invalid for a name that is absolute or that has a
# segment `.` or `..`, by the first sentence of §26.12.

# SFI-68: it does I/O. SF-12: the storage is full or may not be written to.
# SFI-178: what happens to a file that has the name already. It is replaced in
# one step.
/// Keeps `data` under a name such as `invoices/7.pdf`.
fn save(name: str, data: bytes) -> void
    effects fs.write
    errors Invalid
    marks waits
    native std_storage_save

# SFI-68: it does I/O. SF-12: it cannot be read though it is there; it is past
# the size limit of a value (SFI-142).
/// All that is stored under a name. Throws NotFound if nothing is.
fn read(name: str) -> bytes
    effects fs.read
    errors Invalid, NotFound
    marks waits
    native std_storage_read

# SFI-68: it does I/O.
# SFI-180: whether NotFound comes from this call or ends the stream. Here it is
# the call, which looks for the file before it returns.
# SF-12: the file is there and cannot be opened; a later piece cannot be read,
# and the stream ends with it.
/// What is stored under a name, in pieces, for a file that is too large for
/// memory. Throws NotFound if there is none.
fn open(name: str) -> stream<bytes>
    effects fs.read
    errors Invalid, NotFound
    marks waits
    native std_storage_open

# SFI-68: it does I/O. SF-12: the storage cannot be read.
/// Whether something is stored under a name. By the time you act on it,
/// another turn may have changed that.
fn exists(name: str) -> bool
    effects fs.read
    errors Invalid
    marks waits
    native std_storage_exists

# SFI-68: it does I/O. SF-12: the storage may not be written to; nothing has the
# name.
/// Takes a file out of the storage. No rollback brings it back.
fn delete(name: str) -> void
    effects fs.write
    errors Invalid
    marks waits
    native std_storage_delete
