-- wrk lua script: rotates through endpoints to stress different subsystems

local paths = {
  "/ping",
  "/json",
  "/alloc?n=50",
  "/alloc?n=200",
  "/cpu",
  "/fib",
  "/cycle",
  "/string-heavy",
  "/caught",
  "/error",
}

local counter = 0

request = function()
  counter = counter + 1
  local path = paths[(counter % #paths) + 1]
  return wrk.format("GET", path)
end
