def fib(n):
    """Calculate the nth Fibonacci number using simple recursion."""
    if n <= 1:
        return n
    return fib(n - 1) + fib(n - 2)

if __name__ == "__main__":
    n = 40

    result = fib(n)
    print(f"fib({n}) = {result}")
