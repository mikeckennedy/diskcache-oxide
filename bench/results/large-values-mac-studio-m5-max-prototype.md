Large values, random bytes (nothing compresses), median of 3 rounds, each operation in a fresh process. oxide 0.5.9, Python 3.14.10, mac-studio-m5-max-prototype. Peak growth is the rise in the process's RSS high-water mark during the operation, beyond what the caller already held.

| Size | Backend | Operation | Peak growth (MiB) | Growth / value | MiB/s |
|---|---|---|---|---|---|
| 1 MiB | oxide | set bytes | 0.2 | 0.17x | 2,610 |
| 1 MiB | oxide | get bytes | 2.1 | 2.11x | 5,188 |
| 1 MiB | oxide | set stream 1 | 1.2 | 1.16x | 2,106 |
| 1 MiB | oxide | set stream 4 | 2.2 | 2.20x | 1,813 |
| 1 MiB | oxide | get stream 1 | 1.1 | 1.12x | 6,725 |
| 1 MiB | oxide | get stream 4 | 1.1 | 1.12x | 7,020 |
| 1 MiB | diskcache | set bytes | 0.1 | 0.11x | 970 |
| 1 MiB | diskcache | get bytes | 1.0 | 1.03x | 7,034 |
| 1 MiB | diskcache | set read=True | 2.2 | 2.17x | 1,154 |
| 1 MiB | diskcache | get read=True | 1.1 | 1.06x | 7,069 |
| 100 MiB | oxide | set bytes | 0.2 | 0.00x | 13,230 |
| 100 MiB | oxide | get bytes | 200.1 | 2.00x | 6,926 |
| 100 MiB | oxide | set stream 1 | 1.2 | 0.01x | 7,857 |
| 100 MiB | oxide | set stream 4 | 4.3 | 0.04x | 7,957 |
| 100 MiB | oxide | get stream 1 | 2.1 | 0.02x | 22,328 |
| 100 MiB | oxide | get stream 4 | 8.2 | 0.08x | 19,966 |
| 100 MiB | diskcache | set bytes | 0.1 | 0.00x | 2,483 |
| 100 MiB | diskcache | get bytes | 100.0 | 1.00x | 11,634 |
| 100 MiB | diskcache | set read=True | 8.2 | 0.08x | 7,107 |
| 100 MiB | diskcache | get read=True | 2.0 | 0.02x | 19,509 |
| 1024 MiB | oxide | set bytes | 0.2 | 0.00x | 11,515 |
| 1024 MiB | oxide | get bytes | 2,048.1 | 2.00x | 6,507 |
| 1024 MiB | oxide | set stream 1 | 1.2 | 0.00x | 8,815 |
| 1024 MiB | oxide | set stream 4 | 4.3 | 0.00x | 8,543 |
| 1024 MiB | oxide | get stream 1 | 2.1 | 0.00x | 19,575 |
| 1024 MiB | oxide | get stream 4 | 8.2 | 0.01x | 19,104 |
| 1024 MiB | diskcache | set bytes | 0.1 | 0.00x | 2,401 |
| 1024 MiB | diskcache | get bytes | 1,024.0 | 1.00x | 11,213 |
| 1024 MiB | diskcache | set read=True | 8.2 | 0.01x | 8,150 |
| 1024 MiB | diskcache | get read=True | 2.0 | 0.00x | 21,284 |
