prelude upload

# Reading an uploaded file (§15.5(2)). T-CD-03 binds these; `save` and `stream`
# are in `files.sig`.

/// What the file was called where it came from. The client says so, and it may
/// be any text: never use it as a path.
fn filename(u: Upload) -> str
    effects none
    errors none
    marks member
    native std_upload_filename

/// The media type that the client claims. Look into the bytes if it matters.
fn media(u: Upload) -> str
    effects none
    errors none
    marks member
    native std_upload_media

/// How many bytes the file has.
fn size(u: Upload) -> int
    effects none
    errors none
    marks member
    native std_upload_size

# SFI-71: §15.5(2) states no effect. An upload lies in a file, and §10.2 gives
# `fs.read` to reading one.
# SFI-68: it does I/O.
# SF-12: the file cannot be read.
# SFI-84: the name is also the word of a type.
/// The whole file at once. For one that may be large, `u.stream()` needs less
/// memory.
fn bytes(u: Upload) -> bytes
    effects fs.read
    errors none
    marks waits
    native std_upload_bytes
