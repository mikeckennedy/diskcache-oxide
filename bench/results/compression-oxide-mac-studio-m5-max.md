Compression through the cache: `set(key, chunks, read=True, compress=level)` from 1 MiB chunks, then `read(key)` in 1 MiB chunks and `get(key)`, one thread, median of 3 runs. oxide 0.5.9, Python 3.14.10, mac-studio-m5-max. MB/s of uncompressed data; level 0 stores the value as it is. Ratio is the corpus over its value file on disk: 1.00x at a level above 0 is the first-MiB test storing a value that does not shrink as it is.

| Corpus | Size (MiB) | Level | On disk (MiB) | Ratio | Set MB/s | Read MB/s | Get MB/s |
|---|---|---|---|---|---|---|---|
| repo text | 45.4 | 0 | 45.4 | 1.00x | 11,546 | 26,203 | 23,025 |
| repo text | 45.4 | 1 | 2.8 | 16.42x | 2,330 | 6,014 | 6,058 |
| repo text | 45.4 | 3 | 2.4 | 19.19x | 1,766 | 5,670 | 5,683 |
| repo text | 45.4 | 6 | 2.1 | 22.03x | 728 | 6,165 | 6,186 |
| repo text | 45.4 | 9 | 2.0 | 23.05x | 480 | 6,266 | 6,358 |
| json records | 64.0 | 0 | 64.0 | 1.00x | 11,423 | 25,577 | 21,161 |
| json records | 64.0 | 1 | 15.0 | 4.28x | 897 | 2,149 | 2,162 |
| json records | 64.0 | 3 | 14.9 | 4.30x | 533 | 1,847 | 1,855 |
| json records | 64.0 | 6 | 13.8 | 4.65x | 180 | 1,845 | 1,840 |
| json records | 64.0 | 9 | 12.9 | 4.95x | 113 | 2,009 | 2,007 |
| csv numbers | 64.0 | 0 | 64.0 | 1.00x | 10,731 | 24,161 | 21,010 |
| csv numbers | 64.0 | 1 | 27.4 | 2.33x | 655 | 1,986 | 2,003 |
| csv numbers | 64.0 | 3 | 29.6 | 2.16x | 256 | 1,157 | 1,203 |
| csv numbers | 64.0 | 6 | 27.8 | 2.30x | 104 | 1,172 | 1,185 |
| csv numbers | 64.0 | 9 | 27.4 | 2.33x | 58 | 1,116 | 1,149 |
| gzipped text | 8.0 | 0 | 8.0 | 1.00x | 9,088 | 33,888 | 30,877 |
| gzipped text | 8.0 | 1 | 8.0 | 1.00x | 8,037 | 35,045 | 30,661 |
| gzipped text | 8.0 | 3 | 8.0 | 1.00x | 7,735 | 35,917 | 31,769 |
| gzipped text | 8.0 | 6 | 8.0 | 1.00x | 5,160 | 34,454 | 31,100 |
| gzipped text | 8.0 | 9 | 8.0 | 1.00x | 4,633 | 35,180 | 31,067 |
| random | 64.0 | 0 | 64.0 | 1.00x | 11,750 | 25,554 | 21,071 |
| random | 64.0 | 1 | 64.0 | 1.00x | 11,741 | 25,018 | 21,581 |
| random | 64.0 | 3 | 64.0 | 1.00x | 11,070 | 25,577 | 21,045 |
| random | 64.0 | 6 | 64.0 | 1.00x | 11,179 | 26,365 | 21,356 |
| random | 64.0 | 9 | 64.0 | 1.00x | 10,781 | 22,210 | 19,239 |
