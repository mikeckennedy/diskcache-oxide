"""`Cache.read(key)` is documented to return a binary file, but returns the value itself unless it is in a file."""

import tempfile

import diskcache

with tempfile.TemporaryDirectory() as tmp, diskcache.Cache(tmp) as cache:
    cache.set('small', b'bytes')
    cache.set('text', 'str')
    cache.set('number', 5)
    got = {key: cache.read(key) for key in ('small', 'text', 'number')}
    for key, value in got.items():
        print(f'read({key!r}) ->', type(value).__name__, repr(value))
    bug = not all(hasattr(value, 'read') for value in got.values())
    print('BUG REPRODUCED (documented ":return: file open for reading in binary mode")' if bug else 'not reproduced')
    raise SystemExit(1 if bug else 0)
