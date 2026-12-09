Repeated `get` of a spilled `bytes` value, one key per thread on a shared handle, 2 s a round, median of 3. oxide 0.5.9, Python 3.14.10, mac-studio-m5-max, step4.

| Size | Threads | oxide gets/s | diskcache gets/s | Ratio | oxide MiB/s |
|---|---|---|---|---|---|
| 64 KiB | 1 | 82,538 | 69,978 | 1.18x | 5,159 |
| 64 KiB | 8 | 65,889 | 11,444 | 5.76x | 4,118 |
| 450 KiB | 1 | 47,302 | 45,059 | 1.05x | 20,787 |
| 450 KiB | 8 | 37,707 | 11,415 | 3.30x | 16,571 |
| 1,024 KiB | 1 | 28,796 | 29,436 | 0.98x | 28,796 |
| 1,024 KiB | 8 | 36,542 | 11,691 | 3.13x | 36,542 |
| 102,400 KiB | 1 | 201 | 229 | 0.88x | 20,097 |
| 102,400 KiB | 8 | 611 | 662 | 0.92x | 61,071 |
