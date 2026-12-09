Repeated `get` of a spilled `bytes` value, one key per thread on a shared handle, 2 s a round, median of 3. oxide 0.5.9, Python 3.14.10, mac-studio-m5-max, step1.

| Size | Threads | oxide gets/s | diskcache gets/s | Ratio | oxide MiB/s |
|---|---|---|---|---|---|
| 64 KiB | 1 | 78,465 | 69,053 | 1.14x | 4,904 |
| 64 KiB | 8 | 62,606 | 11,552 | 5.42x | 3,913 |
| 450 KiB | 1 | 39,861 | 45,171 | 0.88x | 17,517 |
| 450 KiB | 8 | 33,779 | 11,577 | 2.92x | 14,844 |
| 1,024 KiB | 1 | 22,974 | 29,798 | 0.77x | 22,974 |
| 1,024 KiB | 8 | 28,865 | 11,884 | 2.43x | 28,865 |
| 102,400 KiB | 1 | 165 | 229 | 0.72x | 16,509 |
| 102,400 KiB | 8 | 453 | 665 | 0.68x | 45,335 |
