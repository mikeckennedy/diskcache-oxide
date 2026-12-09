Repeated `get` of a spilled `bytes` value, one key per thread on a shared handle, 2 s a round, median of 3. oxide 0.5.9, Python 3.14.10t, mac-studio-m5-max, step3.

| Size | Threads | oxide gets/s | diskcache gets/s | Ratio | oxide MiB/s |
|---|---|---|---|---|---|
| 64 KiB | 1 | 85,611 | 69,944 | 1.22x | 5,351 |
| 64 KiB | 8 | 159,930 | 137,903 | 1.16x | 9,996 |
| 450 KiB | 1 | 47,416 | 45,279 | 1.05x | 20,837 |
| 450 KiB | 8 | 138,198 | 128,415 | 1.08x | 60,732 |
| 1,024 KiB | 1 | 28,915 | 29,566 | 0.98x | 28,915 |
| 1,024 KiB | 8 | 102,850 | 110,645 | 0.93x | 102,850 |
| 102,400 KiB | 1 | 206 | 225 | 0.91x | 20,580 |
| 102,400 KiB | 8 | 629 | 642 | 0.98x | 62,907 |
