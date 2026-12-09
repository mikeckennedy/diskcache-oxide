Large values, random bytes (nothing compresses), median of 3 rounds, each operation in a fresh process. oxide 0.5.9, Python 3.14.10, mac-studio-m5-max. Peak growth is the rise in the process's RSS high-water mark during the operation, beyond what the caller already held.

| Size | Backend | Operation | Peak growth (MiB) | Growth / value | MiB/s |
|---|---|---|---|---|---|
| 1 MiB | oxide | set bytes | 0.3 | 0.27x | 2,247 |
| 1 MiB | oxide | get bytes | 2.2 | 2.19x | 4,181 |
| 1 MiB | diskcache | set bytes | 0.1 | 0.09x | 940 |
| 1 MiB | diskcache | get bytes | 1.0 | 1.03x | 6,044 |
| 1 MiB | diskcache | set read=True | 2.2 | 2.17x | 1,236 |
| 1 MiB | diskcache | get read=True | 1.1 | 1.06x | 6,065 |
| 100 MiB | oxide | set bytes | 0.3 | 0.00x | 11,820 |
| 100 MiB | oxide | get bytes | 200.2 | 2.00x | 6,357 |
| 100 MiB | diskcache | set bytes | 0.1 | 0.00x | 2,002 |
| 100 MiB | diskcache | get bytes | 100.0 | 1.00x | 11,108 |
| 100 MiB | diskcache | set read=True | 8.2 | 0.08x | 7,090 |
| 100 MiB | diskcache | get read=True | 2.0 | 0.02x | 19,461 |
| 1024 MiB | oxide | set bytes | 0.3 | 0.00x | 9,916 |
| 1024 MiB | oxide | get bytes | 2,048.2 | 2.00x | 6,201 |
| 1024 MiB | diskcache | set bytes | 0.1 | 0.00x | 2,253 |
| 1024 MiB | diskcache | get bytes | 1,024.0 | 1.00x | 10,860 |
| 1024 MiB | diskcache | set read=True | 8.2 | 0.01x | 8,042 |
| 1024 MiB | diskcache | get read=True | 2.0 | 0.00x | 21,363 |
