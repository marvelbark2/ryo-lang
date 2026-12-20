from time import perf_counter


def nums(start: int = 1):
    n = start
    while True:
        yield n
        n += 1


def sum_take(gen, count: int) -> int:
    total = 0
    next_item = gen.__next__

    for _ in range(count):
        total += next_item()

    return total


N = 50_000_000

g = nums(1)

t0 = perf_counter()
result = sum_take(g, N)
t1 = perf_counter()

print(result)
print(f"time: {t1 - t0:.3f}s")
