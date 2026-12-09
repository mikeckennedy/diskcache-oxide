Compression, streamed in 1 MiB chunks, one thread, median of 3 runs. Python 3.14.10, zstd 1.6.0, zlib 1.2.12, lz4 frame, mac-studio-m5-max. MB/s of uncompressed data. `first MiB` is the zstd level 1 ratio of the first 1 MiB alone.

| Corpus | Size (MiB) | first MiB | Codec | Ratio | Compress MB/s | Decompress MB/s |
|---|---|---|---|---|---|---|
| repo text | 45.0 | 5.03x | zstd 1 | 14.22x | 2,308 | 5,538 |
| repo text | 45.0 | 5.03x | zstd 3 | 19.82x | 1,871 | 5,799 |
| repo text | 45.0 | 5.03x | zstd 6 | 22.78x | 786 | 6,826 |
| repo text | 45.0 | 5.03x | zstd 9 | 25.49x | 480 | 6,705 |
| repo text | 45.0 | 5.03x | zstd 19 | 30.18x | 22 | 6,558 |
| repo text | 45.0 | 5.03x | gzip 1 | 4.73x | 329 | 2,241 |
| repo text | 45.0 | 5.03x | gzip 6 | 5.67x | 103 | 2,758 |
| repo text | 45.0 | 5.03x | lz4 | 3.60x | 1,248 | 4,637 |
| json records | 64.0 | 4.24x | zstd 1 | 4.28x | 906 | 2,025 |
| json records | 64.0 | 4.24x | zstd 3 | 4.30x | 524 | 1,869 |
| json records | 64.0 | 4.24x | zstd 6 | 4.65x | 164 | 1,830 |
| json records | 64.0 | 4.24x | zstd 9 | 4.95x | 96 | 2,093 |
| json records | 64.0 | 4.24x | zstd 19 | 6.17x | 3 | 2,337 |
| json records | 64.0 | 4.24x | gzip 1 | 3.70x | 277 | 1,935 |
| json records | 64.0 | 4.24x | gzip 6 | 4.62x | 86 | 1,704 |
| json records | 64.0 | 4.24x | lz4 | 2.61x | 907 | 4,504 |
| csv numbers | 64.0 | 2.19x | zstd 1 | 2.33x | 661 | 1,923 |
| csv numbers | 64.0 | 2.19x | zstd 3 | 2.16x | 238 | 1,173 |
| csv numbers | 64.0 | 2.19x | zstd 6 | 2.30x | 93 | 1,158 |
| csv numbers | 64.0 | 2.19x | zstd 9 | 2.33x | 54 | 1,175 |
| csv numbers | 64.0 | 2.19x | zstd 19 | 2.58x | 2 | 1,343 |
| csv numbers | 64.0 | 2.19x | gzip 1 | 2.07x | 185 | 1,136 |
| csv numbers | 64.0 | 2.19x | gzip 6 | 2.26x | 30 | 970 |
| csv numbers | 64.0 | 2.19x | lz4 | 1.27x | 621 | 4,244 |
| gzipped text | 7.9 | 1.00x | zstd 1 | 1.01x | 4,205 | 13,850 |
| gzipped text | 7.9 | 1.00x | zstd 3 | 1.08x | 862 | 6,008 |
| gzipped text | 7.9 | 1.00x | zstd 6 | 1.14x | 286 | 3,780 |
| gzipped text | 7.9 | 1.00x | zstd 9 | 1.24x | 184 | 2,737 |
| gzipped text | 7.9 | 1.00x | zstd 19 | 1.33x | 13 | 2,112 |
| gzipped text | 7.9 | 1.00x | gzip 1 | 1.02x | 81 | 859 |
| gzipped text | 7.9 | 1.00x | gzip 6 | 1.02x | 78 | 864 |
| gzipped text | 7.9 | 1.00x | lz4 | 1.01x | 3,868 | 19,735 |
| random | 64.0 | 1.00x | zstd 1 | 1.00x | 5,296 | 16,789 |
| random | 64.0 | 1.00x | zstd 3 | 1.00x | 5,248 | 16,153 |
| random | 64.0 | 1.00x | zstd 6 | 1.00x | 4,901 | 17,085 |
| random | 64.0 | 1.00x | zstd 9 | 1.00x | 3,983 | 16,785 |
| random | 64.0 | 1.00x | zstd 19 | 1.00x | 12 | 16,438 |
| random | 64.0 | 1.00x | gzip 1 | 1.00x | 88 | 14,431 |
| random | 64.0 | 1.00x | gzip 6 | 1.00x | 86 | 13,286 |
| random | 64.0 | 1.00x | lz4 | 1.00x | 4,873 | 19,627 |
