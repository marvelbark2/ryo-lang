prelude files

# Keeping an uploaded file (§15.5(2), §26.12). T-OT-04 binds both; the rest of
# an Upload is in `upload.sig`.

# SFI-179: whether the rule for names given to `storage` holds here. §15.5(2)
# sends the file there under a name, so it does, with the same Invalid.
# SFI-68: it does I/O.
# SF-12: the storage is full or may not be written to.
/// Keeps the file for good: it goes to the storage under the name `to`, where
/// `storage.read` finds it. Throws Invalid for a name that `storage.save` would
/// not take either.
fn save(u: Upload, to: str) -> void
    effects fs.write
    errors Invalid
    marks waits
    native std_files_save

# SFI-71: the effect, as for `u.bytes()` (`upload.sig`).
# SF-12: the file cannot be read; the stream ends with it.
# SFI-84: the name is also the word of a type.
/// The file in pieces, for one that is too large for memory. The reading starts
/// with the reader, so this call does not wait.
fn stream(u: Upload) -> stream<bytes>
    effects fs.read
    errors none
    native std_files_stream
