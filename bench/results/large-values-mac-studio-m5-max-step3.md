Large values, random bytes (nothing compresses), median of 3 rounds, each operation in a fresh process. oxide 0.5.9, Python 3.14.10, mac-studio-m5-max. Peak growth is the rise in the process's RSS high-water mark during the operation, beyond what the caller already held.

| Size | Backend | Operation | Peak growth (MiB) | Growth / value | MiB/s |
|---|---|---|---|---|---|
| 1 MiB | oxide | set bytes | 0.3 | 0.28x | 2,690 |
| 1 MiB | oxide | get bytes | 1.2 | 1.25x | 6,795 |
| 1 MiB | oxide | set read=True | 1.3 | 1.27x | 2,112 |
| 1 MiB | oxide | get read=True | 1.3 | 1.34x | 6,286 |
| 1 MiB | diskcache | set bytes | 0.1 | 0.09x | 1,136 |
| 1 MiB | diskcache | get bytes | 1.0 | 1.03x | 7,897 |
| 1 MiB | diskcache | set read=True | 2.2 | 2.17x | 1,399 |
| 1 MiB | diskcache | get read=True | 1.1 | 1.06x | 7,405 |
| 100 MiB | oxide | set bytes | 0.2 | 0.00x | 14,327 |
| 100 MiB | oxide | get bytes | 100.3 | 1.00x | 10,398 |
| 100 MiB | oxide | set read=True | 1.3 | 0.01x | 8,947 |
| 100 MiB | oxide | get read=True | 2.3 | 0.02x | 20,239 |
| 100 MiB | diskcache | set bytes | 0.1 | 0.00x | 2,534 |
| 100 MiB | diskcache | get bytes | 100.0 | 1.00x | 12,197 |
| 100 MiB | diskcache | set read=True | 8.2 | 0.08x | 8,170 |
| 100 MiB | diskcache | get read=True | 2.0 | 0.02x | 22,690 |
| 1024 MiB | oxide | set bytes | 0.2 | 0.00x | 12,430 |
| 1024 MiB | oxide | get bytes | 1,024.2 | 1.00x | 10,620 |
| 1024 MiB | oxide | set read=True | 1.2 | 0.00x | 9,115 |
| 1024 MiB | oxide | get read=True | 2.3 | 0.00x | 22,019 |
| 1024 MiB | diskcache | set bytes | 0.1 | 0.00x | 2,592 |
| 1024 MiB | diskcache | get bytes | 1,024.0 | 1.00x | 12,344 |
| 1024 MiB | diskcache | set read=True | 8.2 | 0.01x | 8,976 |
| 1024 MiB | diskcache | get read=True | 2.0 | 0.00x | 23,783 |
