import time


def slow_computation():
    total = 0
    i = 0

    while True:
        if i >= 50_000_000:
            break
        total = total + i
        i = i + 1

    return total


if __name__ == "__main__":
    start_time = time.time()
    result = slow_computation()
    end_time = time.time()
    print(f"Computation took {end_time - start_time:.2f} seconds")
    print(result)
