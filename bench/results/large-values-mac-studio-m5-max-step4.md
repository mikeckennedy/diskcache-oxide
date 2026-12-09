Large values, random bytes (nothing compresses), median of 3 rounds, each operation in a fresh process. oxide 0.5.9, Python 3.14.10, mac-studio-m5-max. Peak growth is the rise in the process's RSS high-water mark during the operation, beyond what the caller already held. On disk is everything in the cache directory once the value is stored.

| Size | Backend | Operation | Peak growth (MiB) | Growth / value | MiB/s | On disk (MiB) |
|---|---|---|---|---|---|---|
| 1 MiB | oxide | set bytes | 0.2 | 0.22x | 2,779 | 1.0 |
| 1 MiB | oxide | get bytes | 1.2 | 1.17x | 6,725 | 1.0 |
| 1 MiB | oxide | set read=True | 5.7 | 5.72x | 1,108 | 1.0 |
| 1 MiB | oxide | get read=True | 1.2 | 1.23x | 6,903 | 1.0 |
| 1 MiB | diskcache | set bytes | 0.1 | 0.06x | 988 | 1.0 |
| 1 MiB | diskcache | get bytes | 1.0 | 1.03x | 7,453 | 1.0 |
| 1 MiB | diskcache | set read=True | 2.2 | 2.17x | 1,416 | 1.0 |
| 1 MiB | diskcache | get read=True | 1.1 | 1.06x | 7,355 | 1.0 |
| 100 MiB | oxide | set bytes | 0.2 | 0.00x | 14,051 | 100.0 |
| 100 MiB | oxide | get bytes | 100.2 | 1.00x | 9,787 | 100.0 |
| 100 MiB | oxide | set read=True | 5.8 | 0.06x | 8,198 | 100.0 |
| 100 MiB | oxide | get read=True | 2.3 | 0.02x | 19,936 | 100.0 |
| 100 MiB | diskcache | set bytes | 0.1 | 0.00x | 2,423 | 100.0 |
| 100 MiB | diskcache | get bytes | 100.0 | 1.00x | 11,593 | 100.0 |
| 100 MiB | diskcache | set read=True | 8.2 | 0.08x | 8,065 | 100.0 |
| 100 MiB | diskcache | get read=True | 2.0 | 0.02x | 21,604 | 100.0 |
| 1024 MiB | oxide | set bytes | 0.2 | 0.00x | 12,442 | 1,024.0 |
| 1024 MiB | oxide | get bytes | 1,024.2 | 1.00x | 10,589 | 1,024.0 |
| 1024 MiB | oxide | set read=True | 5.8 | 0.01x | 9,016 | 1,024.0 |
| 1024 MiB | oxide | get read=True | 2.3 | 0.00x | 21,385 | 1,024.0 |
| 1024 MiB | diskcache | set bytes | 0.1 | 0.00x | 2,649 | 1,024.0 |
| 1024 MiB | diskcache | get bytes | 1,024.0 | 1.00x | 12,257 | 1,024.0 |
| 1024 MiB | diskcache | set read=True | 8.2 | 0.01x | 8,998 | 1,024.0 |
| 1024 MiB | diskcache | get read=True | 2.0 | 0.00x | 23,280 | 1,024.0 |
