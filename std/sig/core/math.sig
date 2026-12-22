module std.math

# Functions of `float` (§26.3). T-SL-03 binds them. None fails: outside its
# domain a function yields NaN or an infinity, as a division by zero does
# (§6.6). The last digit of a result may differ between implementations.

/// The number e to the power `x`.
fn exp(x: float) -> float
    effects none
    errors none
    native std_math_exp

/// The natural logarithm.
fn ln(x: float) -> float
    effects none
    errors none
    native std_math_ln

/// The logarithm to base 10.
fn log10(x: float) -> float
    effects none
    errors none
    native std_math_log10

/// The sine of an angle in radians.
fn sin(x: float) -> float
    effects none
    errors none
    native std_math_sin

/// The cosine of an angle in radians.
fn cos(x: float) -> float
    effects none
    errors none
    native std_math_cos

/// `x` to the power `y`. For whole numbers there is `a.pow(n)`.
fn pow(x: float, y: float) -> float
    effects none
    errors none
    native std_math_pow
