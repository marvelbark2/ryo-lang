def fib(n):
    """Calculate the nth Fibonacci number using simple recursion."""
    if n <= 1:
        return n
    return fib(n - 1) + fib(n - 2)


def fib_recursive(n, a=0, b=1):
    if n <= 0:
        return  # Stop constraint

    yield a  # 1. Yield current value

    # 2. Recurse: Delegate to the next step
    # "yield from" is crucial. Without it, you just return a generator object that never runs.
    yield from fib_recursive(n - 1, b, a + b)


def fib_val(n):
    vals = fib_recursive(n)
    last = next(vals)
    for last in vals:
        continue
    return last


if __name__ == "__main__":
    result = fib_val(40)
    print(result)
