# GitHub-built vs locally built macOS wheels (plan 39, step 5)

On the Mac mini (M4 Pro), 2026-12-21, idle. diskcache-oxide 0.6.11: the GitHub wheels from the rehearsal (release-build run 50681612961, commit 19fc6bb9) against the PyPI wheels, built on the Mac Studio by `make wheels` from v0.6.11 (0b227aa1); no shipped code differs between the two commits. `python -m bench.baseline --backend oxide`, 10 rounds per Python, both builds each round, the order swapped every round; each cell is the median of the 10 runs. "GitHub slower by" is the GitHub median against the local one, latency or time up or throughput down (negative: GitHub's is faster). Rows for `len` and `volume` (a few ns) are left out as timer noise.

## Python 3.14: 10 GitHub runs, 10 local (PyPI 0.6.11) runs

| metric | GitHub median | local median | GitHub slower by |
|---|---|---|---|
| get_hit_small p50_us | 1.120 | 1.116 | +0.4% |
| get_hit_small p99_us | 1.333 | 1.292 | +3.2% |
| get_hit_small_dict p50_us | 1.552 | 1.554 | -0.2% |
| get_hit_small_dict p99_us | 1.875 | 1.895 | -1.1% |
| get_miss p50_us | 0.959 | 0.956 | +0.3% |
| get_miss p99_us | 1.167 | 1.125 | +3.7% |
| set_small p50_us | 22.222 | 22.250 | -0.1% |
| set_small p99_us | 28.833 | 29.208 | -1.3% |
| get_random_wide p50_us | 3.015 | 3.018 | -0.1% |
| get_random_wide p99_us | 3.875 | 3.812 | +1.6% |
| get_page_entry_450k p50_us | 29.125 | 29.041 | +0.3% |
| get_page_entry_450k p99_us | 31.896 | 31.834 | +0.2% |
| set_page_entry_450k p50_us | 190.854 | 190.479 | +0.2% |
| set_page_entry_450k p99_us | 253.417 | 246.334 | +2.9% |
| add_incr_counter p50_us | 19.153 | 19.135 | +0.1% |
| add_incr_counter p99_us | 34.354 | 34.770 | -1.2% |
| threads_99to1 1t ops/s | 533,697.022 | 536,413.300 | +0.5% |
| threads_99to1 2t ops/s | 533,481.164 | 540,621.817 | +1.3% |
| threads_99to1 4t ops/s | 535,141.866 | 540,056.959 | +0.9% |
| threads_99to1 8t ops/s | 534,635.317 | 534,201.102 | -0.1% |
| threads_1000to1 1t ops/s | 593,162.950 | 598,875.316 | +1.0% |
| threads_1000to1 2t ops/s | 602,858.828 | 603,606.588 | +0.1% |
| threads_1000to1 4t ops/s | 601,126.693 | 604,026.563 | +0.5% |
| threads_1000to1 8t ops/s | 599,895.521 | 601,717.913 | +0.3% |
| iterkeys_prefix_scan_100k median_ms | 64.419 | 64.511 | -0.1% |
| iterkeys_prefix_scan_400k median_ms | 322.960 | 322.914 | +0.0% |

worst for GitHub: get_miss p99_us +3.7%; best: set_small p99_us -1.3%

## Python 3.14t: 10 GitHub runs, 10 local (PyPI 0.6.11) runs

| metric | GitHub median | local median | GitHub slower by |
|---|---|---|---|
| get_hit_small p50_us | 1.093 | 1.101 | -0.7% |
| get_hit_small p99_us | 1.333 | 1.375 | -3.0% |
| get_hit_small_dict p50_us | 1.616 | 1.608 | +0.5% |
| get_hit_small_dict p99_us | 1.792 | 1.854 | -3.3% |
| get_miss p50_us | 0.953 | 0.953 | +0.0% |
| get_miss p99_us | 1.125 | 1.167 | -3.6% |
| set_small p50_us | 22.286 | 22.259 | +0.1% |
| set_small p99_us | 29.126 | 29.209 | -0.3% |
| get_random_wide p50_us | 3.008 | 3.009 | -0.0% |
| get_random_wide p99_us | 3.771 | 3.729 | +1.1% |
| get_page_entry_450k p50_us | 29.167 | 29.145 | +0.1% |
| get_page_entry_450k p99_us | 32.291 | 31.854 | +1.4% |
| set_page_entry_450k p50_us | 190.292 | 189.834 | +0.2% |
| set_page_entry_450k p99_us | 250.917 | 247.875 | +1.2% |
| add_incr_counter p50_us | 18.968 | 18.825 | +0.8% |
| add_incr_counter p99_us | 34.104 | 34.146 | -0.1% |
| threads_99to1 1t ops/s | 547,589.619 | 540,928.633 | -1.2% |
| threads_99to1 2t ops/s | 850,512.482 | 848,383.830 | -0.3% |
| threads_99to1 4t ops/s | 1,150,103.773 | 1,150,243.566 | +0.0% |
| threads_99to1 8t ops/s | 636,138.237 | 635,898.456 | -0.0% |
| threads_1000to1 1t ops/s | 614,795.885 | 604,630.027 | -1.7% |
| threads_1000to1 2t ops/s | 1,109,687.606 | 1,097,847.146 | -1.1% |
| threads_1000to1 4t ops/s | 1,729,268.201 | 1,720,390.915 | -0.5% |
| threads_1000to1 8t ops/s | 843,209.882 | 847,965.366 | +0.6% |
| iterkeys_prefix_scan_100k median_ms | 65.558 | 65.795 | -0.4% |
| iterkeys_prefix_scan_400k median_ms | 325.785 | 326.192 | -0.1% |

worst for GitHub: get_page_entry_450k p99_us +1.4%; best: get_miss p99_us -3.6%
