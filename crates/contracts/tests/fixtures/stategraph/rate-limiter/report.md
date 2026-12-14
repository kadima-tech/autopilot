# Rate limiter

TLC reached 25 states and 38 steps.

## NeverOver breaks

1. Accepting requests
2. a first request reads the count: One request holds a stale count
3. a second request reads first: Two requests read the same count
4. the first request is let through: One request through, one waiting
5. the second request is let through: Two requests through on one count
6. the count is written: Too many allowed

## Rules that hold
NoDeadlock
