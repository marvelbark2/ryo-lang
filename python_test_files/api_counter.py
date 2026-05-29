from fastapi import FastAPI
from pydantic import BaseModel

app = FastAPI(
    title="Counter API",
    version="1.0.0",
    description="Simple in-memory counter service",
)


class CounterResponse(BaseModel):
    count: int


class CounterService:
    def __init__(self) -> None:
        self.count = 0

    def get(self) -> int:
        return self.count

    def increment(self) -> int:
        self.count += 1
        return self.count

    def decrement(self) -> int:
        self.count -= 1
        return self.count

    def reset(self) -> int:
        self.count = 0
        return self.count


counter = CounterService()


@app.get("/", response_model=CounterResponse)
def read_counter():
    return {"count": counter.get()}


@app.get("/increment", response_model=CounterResponse)
def increment_counter():
    return {"count": counter.increment()}


@app.get("/decrement", response_model=CounterResponse)
def decrement_counter():
    return {"count": counter.decrement()}


@app.get("/reset", response_model=CounterResponse)
def reset_counter():
    return {"count": counter.reset()}
