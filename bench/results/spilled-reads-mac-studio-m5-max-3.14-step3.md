Repeated `get` of a spilled `bytes` value, one key per thread on a shared handle, 2 s a round, median of 3. oxide 0.5.9, Python 3.14.10, mac-studio-m5-max, step3.

| Size | Threads | oxide gets/s | diskcache gets/s | Ratio | oxide MiB/s |
|---|---|---|---|---|---|
| 64 KiB | 1 | 83,958 | 70,190 | 1.20x | 5,247 |
| 64 KiB | 8 | 66,464 | 11,579 | 5.74x | 4,154 |
| 450 KiB | 1 | 47,064 | 44,929 | 1.05x | 20,682 |
| 450 KiB | 8 | 37,912 | 11,647 | 3.26x | 16,661 |
| 1,024 KiB | 1 | 28,880 | 29,709 | 0.97x | 28,880 |
| 1,024 KiB | 8 | 36,854 | 11,910 | 3.09x | 36,854 |
| 102,400 KiB | 1 | 204 | 232 | 0.88x | 20,373 |
| 102,400 KiB | 8 | 611 | 668 | 0.91x | 61,101 |
