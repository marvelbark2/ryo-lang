module std.metrics

# Numbers for whoever runs the application (§26.13). T-OT-03 binds them. How
# they come out is the implementation's affair, and so is a name or a label that
# it cannot write.

/// Adds `by` to a running total, such as the orders placed. Each set of labels
/// has a total of its own, so keep the number of different values small.
fn count(name: str, by: int = 1, labels: map<str, str> = [:]) -> void
    effects none
    errors none
    native std_metrics_count

/// Notes one measured value, such as the seconds that something took, for
/// averages and the like. Labels as for `count`.
fn observe(name: str, value: float, labels: map<str, str> = [:]) -> void
    effects none
    errors none
    native std_metrics_observe
