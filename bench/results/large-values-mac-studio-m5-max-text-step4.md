Large values, JSON lines (text that compresses), median of 3 rounds, each operation in a fresh process. oxide 0.5.9, Python 3.14.10, mac-studio-m5-max. Peak growth is the rise in the process's RSS high-water mark during the operation, beyond what the caller already held. On disk is everything in the cache directory once the value is stored.

| Size | Backend | Operation | Peak growth (MiB) | Growth / value | MiB/s | On disk (MiB) |
|---|---|---|---|---|---|---|
| 1 MiB | oxide | set bytes | 0.2 | 0.20x | 2,620 | 1.0 |
| 1 MiB | oxide | get bytes | 1.2 | 1.17x | 6,485 | 1.0 |
| 1 MiB | oxide | set read=True | 4.8 | 4.83x | 479 | 0.2 |
| 1 MiB | oxide | get read=True | 2.6 | 2.56x | 1,479 | 0.2 |
| 1 MiB | oxide | set bytes compress=True | 3.6 | 3.59x | 506 | 0.2 |
| 1 MiB | oxide | get bytes (compressed) | 2.5 | 2.52x | 1,523 | 0.2 |
| 1 MiB | diskcache | set bytes | 0.1 | 0.08x | 1,135 | 1.0 |
| 1 MiB | diskcache | get bytes | 1.0 | 1.03x | 7,297 | 1.0 |
| 1 MiB | diskcache | set read=True | 2.2 | 2.16x | 1,403 | 1.0 |
| 1 MiB | diskcache | get read=True | 1.1 | 1.06x | 6,548 | 1.0 |
| 100 MiB | oxide | set bytes | 0.2 | 0.00x | 14,119 | 100.0 |
| 100 MiB | oxide | get bytes | 100.2 | 1.00x | 10,007 | 100.0 |
| 100 MiB | oxide | set read=True | 6.0 | 0.06x | 555 | 21.5 |
| 100 MiB | oxide | get read=True | 4.9 | 0.05x | 1,857 | 21.5 |
| 100 MiB | oxide | set bytes compress=True | 4.7 | 0.05x | 569 | 21.5 |
| 100 MiB | oxide | get bytes (compressed) | 102.8 | 1.03x | 1,746 | 21.5 |
| 100 MiB | diskcache | set bytes | 0.1 | 0.00x | 2,576 | 100.0 |
| 100 MiB | diskcache | get bytes | 100.0 | 1.00x | 12,213 | 100.0 |
| 100 MiB | diskcache | set read=True | 8.2 | 0.08x | 7,869 | 100.0 |
| 100 MiB | diskcache | get read=True | 2.0 | 0.02x | 21,370 | 100.0 |
| 1024 MiB | oxide | set bytes | 0.2 | 0.00x | 12,170 | 1,024.0 |
| 1024 MiB | oxide | get bytes | 1,024.2 | 1.00x | 10,252 | 1,024.0 |
| 1024 MiB | oxide | set read=True | 5.9 | 0.01x | 549 | 219.7 |
| 1024 MiB | oxide | get read=True | 4.8 | 0.00x | 1,893 | 219.7 |
| 1024 MiB | oxide | set bytes compress=True | 4.7 | 0.00x | 572 | 219.7 |
| 1024 MiB | oxide | get bytes (compressed) | 1,026.8 | 1.00x | 1,773 | 219.7 |
| 1024 MiB | diskcache | set bytes | 0.1 | 0.00x | 2,397 | 1,024.0 |
| 1024 MiB | diskcache | get bytes | 1,024.0 | 1.00x | 12,227 | 1,024.0 |
| 1024 MiB | diskcache | set read=True | 8.2 | 0.01x | 8,589 | 1,024.0 |
| 1024 MiB | diskcache | get read=True | 2.0 | 0.00x | 23,286 | 1,024.0 |
