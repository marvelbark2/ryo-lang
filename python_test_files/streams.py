# stream_bench.py
import time


def hot_counter(n: int):
    i = 0
    while i < n:
        yield i
        i += 1


def test_yield_resume_overhead():
    n = 50_000_000
    s = 0

    t0 = time.perf_counter()
    for x in hot_counter(n):
        s += x
    elapsed = time.perf_counter() - t0

    print({"elapsed": elapsed, "result": s})


if __name__ == "__main__":
    test_yield_resume_overhead()
