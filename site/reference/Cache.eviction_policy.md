# Cache.eviction_policy

`'least-recently-stored'` or `'none'`, as this handle last saw it stored (at open or its own `reset`). Writes read the stored policy afresh, so another process's change applies at once.

`Cache.eviction_policy: Literal["least-recently-stored", "none"]`
