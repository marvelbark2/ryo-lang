module std.fs

# Files beside the program (§26.12). T-OT-04 binds them. A path starts at the
# root of the package.
#
# SF-12, for all three: a path that is absolute or leads out of the package by
# `..`. For such a name `storage` throws Invalid; for these §26.12 says nothing.

# SFI-68: it does I/O. SF-12: it cannot be read though it is there; it is past
# the size limit of a value (SFI-142); the path, as said above.
/// The contents of a file. Throws NotFound if there is none.
fn read(path: str) -> bytes
    effects fs.read
    errors NotFound
    marks waits
    native std_fs_read

# SFI-68: it does I/O. SF-12: as for `read`, and bytes that are not UTF-8.
/// The contents of a text file. Throws NotFound if there is none.
fn read_text(path: str) -> str
    effects fs.read
    errors NotFound
    marks waits
    native std_fs_read_text

# SFI-68: it does I/O. SF-12: the disk is full or the file may not be written; a
# directory of the path is missing; the path, as said above.
# SFI-178: what happens to a file that is there already. It is replaced in one
# step.
/// Puts `data` in a file. What users send belongs in `storage` instead.
fn write(path: str, data: bytes) -> void
    effects fs.write
    errors none
    marks waits
    native std_fs_write
