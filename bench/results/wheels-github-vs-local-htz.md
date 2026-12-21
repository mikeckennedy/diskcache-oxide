# GitHub-built vs locally built x86_64 Linux wheels (plan 39, step 5)

On htz (Talk Python's production server: AMD EPYC-Rome, 8 vCPUs, Ubuntu 24.04, kernel 6.8), 2026-12-21, 13:19 to 14:08, with production traffic beside it (load about 1), every run under `nice -n 10` so production won any contention. diskcache-oxide 0.6.11, `manylinux_2_28_x86_64`: the GitHub wheels from the rehearsal (release-build run 50681612961, commit 19fc6bb9, built on ubuntu-24.04) against the PyPI wheels, built on the Mac Studio by `make wheels` from v0.6.11 (0b227aa1) in the manylinux_2_28 container under Rosetta; no shipped code differs between the two commits. uv's managed CPython 3.14.11 and 3.14.11t. `python -m bench.baseline --backend oxide`, 10 rounds per Python, both builds each round, the order swapped every round; each cell is the median of the 10 runs. "GitHub slower by" is the GitHub median against the local one, latency or time up or throughput down (negative: GitHub's is faster). Rows for `len` and `volume` (a few ns) are left out as timer noise. A shared server makes the p99 rows noisier than on the idle Mac mini; the p50s and throughputs are the ones to read.

## Python 3.14: 10 GitHub runs, 10 local (PyPI 0.6.11) runs

| metric | GitHub median | local median | GitHub slower by |
|---|---|---|---|
| get_hit_small p50_us | 3.240 | 3.295 | -1.7% |
| get_hit_small p99_us | 6.928 | 6.672 | +3.8% |
| get_hit_small_dict p50_us | 4.358 | 4.411 | -1.2% |
| get_hit_small_dict p99_us | 11.762 | 11.848 | -0.7% |
| get_miss p50_us | 2.824 | 2.837 | -0.5% |
| get_miss p99_us | 5.046 | 5.054 | -0.2% |
| set_small p50_us | 64.462 | 64.152 | +0.5% |
| set_small p99_us | 106.966 | 107.438 | -0.4% |
| get_random_wide p50_us | 7.784 | 7.848 | -0.8% |
| get_random_wide p99_us | 22.022 | 21.230 | +3.7% |
| get_page_entry_450k p50_us | 58.781 | 58.791 | -0.0% |
| get_page_entry_450k p99_us | 89.073 | 88.692 | +0.4% |
| set_page_entry_450k p50_us | 543.707 | 542.732 | +0.2% |
| set_page_entry_450k p99_us | 1,466.630 | 1,435.822 | +2.1% |
| add_incr_counter p50_us | 55.836 | 55.437 | +0.7% |
| add_incr_counter p99_us | 86.978 | 90.419 | -3.8% |
| threads_99to1 1t ops/s | 179,875.587 | 176,820.727 | -1.7% |
| threads_99to1 2t ops/s | 156,094.169 | 156,269.376 | +0.1% |
| threads_99to1 4t ops/s | 131,011.912 | 133,883.149 | +2.2% |
| threads_99to1 8t ops/s | 131,657.129 | 128,287.220 | -2.6% |
| threads_1000to1 1t ops/s | 204,247.213 | 196,293.111 | -3.9% |
| threads_1000to1 2t ops/s | 175,678.815 | 176,874.069 | +0.7% |
| threads_1000to1 4t ops/s | 145,765.373 | 149,974.437 | +2.9% |
| threads_1000to1 8t ops/s | 144,318.209 | 147,592.733 | +2.3% |
| iterkeys_prefix_scan_100k median_ms | 176.342 | 173.463 | +1.7% |
| iterkeys_prefix_scan_400k median_ms | 852.424 | 866.712 | -1.6% |

worst for GitHub: get_hit_small p99_us +3.8%; best: threads_1000to1 1t ops/s -3.9%

## Python 3.14t: 10 GitHub runs, 10 local (PyPI 0.6.11) runs

| metric | GitHub median | local median | GitHub slower by |
|---|---|---|---|
| get_hit_small p50_us | 3.183 | 3.207 | -0.7% |
| get_hit_small p99_us | 6.553 | 7.349 | -10.8% |
| get_hit_small_dict p50_us | 4.340 | 4.380 | -0.9% |
| get_hit_small_dict p99_us | 11.858 | 11.851 | +0.1% |
| get_miss p50_us | 2.716 | 2.743 | -1.0% |
| get_miss p99_us | 5.080 | 5.126 | -0.9% |
| set_small p50_us | 64.661 | 64.662 | -0.0% |
| set_small p99_us | 108.058 | 110.333 | -2.1% |
| get_random_wide p50_us | 7.710 | 7.702 | +0.1% |
| get_random_wide p99_us | 21.636 | 21.577 | +0.3% |
| get_page_entry_450k p50_us | 57.203 | 60.815 | -5.9% |
| get_page_entry_450k p99_us | 85.732 | 95.584 | -10.3% |
| set_page_entry_450k p50_us | 545.974 | 541.245 | +0.9% |
| set_page_entry_450k p99_us | 1,467.678 | 1,467.930 | -0.0% |
| add_incr_counter p50_us | 56.340 | 55.330 | +1.8% |
| add_incr_counter p99_us | 93.907 | 89.288 | +5.2% |
| threads_99to1 1t ops/s | 185,859.914 | 178,589.225 | -3.9% |
| threads_99to1 2t ops/s | 298,138.525 | 298,050.868 | -0.0% |
| threads_99to1 4t ops/s | 395,907.213 | 406,961.212 | +2.8% |
| threads_99to1 8t ops/s | 478,013.786 | 487,106.424 | +1.9% |
| threads_1000to1 1t ops/s | 203,854.511 | 209,433.571 | +2.7% |
| threads_1000to1 2t ops/s | 345,629.571 | 361,447.825 | +4.6% |
| threads_1000to1 4t ops/s | 541,824.812 | 531,873.083 | -1.8% |
| threads_1000to1 8t ops/s | 669,473.836 | 668,458.755 | -0.2% |
| iterkeys_prefix_scan_100k median_ms | 174.970 | 176.642 | -0.9% |
| iterkeys_prefix_scan_400k median_ms | 857.284 | 852.347 | +0.6% |

worst for GitHub: add_incr_counter p99_us +5.2%; best: get_hit_small p99_us -10.8%
