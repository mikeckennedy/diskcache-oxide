Repeated `get` of a spilled `bytes` value, one key per thread on a shared handle, 2 s a round, median of 3. oxide 0.5.9, Python 3.14.10t, mac-studio-m5-max, step1.

| Size | Threads | oxide gets/s | diskcache gets/s | Ratio | oxide MiB/s |
|---|---|---|---|---|---|
| 64 KiB | 1 | 78,064 | 70,286 | 1.11x | 4,879 |
| 64 KiB | 8 | 144,848 | 137,066 | 1.06x | 9,053 |
| 450 KiB | 1 | 39,824 | 44,822 | 0.89x | 17,501 |
| 450 KiB | 8 | 123,624 | 128,035 | 0.97x | 54,327 |
| 1,024 KiB | 1 | 22,925 | 29,653 | 0.77x | 22,925 |
| 1,024 KiB | 8 | 88,910 | 110,053 | 0.81x | 88,910 |
| 102,400 KiB | 1 | 166 | 228 | 0.73x | 16,634 |
| 102,400 KiB | 8 | 564 | 638 | 0.88x | 56,446 |
