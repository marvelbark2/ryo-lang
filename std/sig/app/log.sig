module std.log

# Records for whoever runs the application (§26.13). T-OT-03 binds them.
#
# Each record also says which request or job it belongs to. Without `data` the
# parameter `T` is bound by the default (SFI-80). A `secret` cannot be encoded,
# so none gets into the log by way of `data`.

# SFI-68: `html` inside `data` is written with its deferred parts, which are
# rendered in place (§24.3); which calls can wait is D-71's rule. SF-12: `data`
# that JSON cannot hold, such as an infinite `float`.
/// Notes something that helps to follow what the program does, and that nobody
/// reads otherwise.
fn debug<T: encodable>(message: str, data: T? = null) -> void
    effects none
    errors none
    marks waits
    native std_log_debug

# SFI-68 and SF-12: as for `debug`; `data` that JSON cannot hold.
/// Notes something that went as it should and is worth knowing.
fn info<T: encodable>(message: str, data: T? = null) -> void
    effects none
    errors none
    marks waits
    native std_log_info

# SFI-68 and SF-12: as for `debug`; `data` that JSON cannot hold.
/// Notes something that is not right and did not stop the work.
fn warn<T: encodable>(message: str, data: T? = null) -> void
    effects none
    errors none
    marks waits
    native std_log_warn

# SFI-68 and SF-12: as for `debug`; `data` that JSON cannot hold.
/// Notes something that went wrong and that somebody should look at. It only
/// writes: the turn goes on.
fn error<T: encodable>(message: str, data: T? = null) -> void
    effects none
    errors none
    marks waits
    native std_log_error
