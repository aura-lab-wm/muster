// A least-recently-used cache for pure parsers keyed on their (immutable) input string. Bounded by entry count AND by
// the characters its keys hold, so a few huge diffs cannot pin megabytes; an input too big to be worth keeping is
// parsed again each time instead of cached.

export class Lru<V> {
  private map = new Map<string, V>();
  private chars = 0;
  constructor(readonly maxEntries: number, readonly maxChars: number) {}

  get size(): number { return this.map.size; }
  get weight(): number { return this.chars; }

  get(key: string): V | undefined {
    const v = this.map.get(key);
    if (v !== undefined) { this.map.delete(key); this.map.set(key, v); }
    return v;
  }

  /** Stores `val` and returns it. A key over a quarter of the budget is not stored. */
  set(key: string, val: V): V {
    if (key.length * 4 > this.maxChars) return val;
    if (this.map.delete(key)) this.chars -= key.length;
    this.map.set(key, val);
    this.chars += key.length;
    while (this.map.size > this.maxEntries || this.chars > this.maxChars) {
      const oldest = this.map.keys().next().value as string;
      this.map.delete(oldest);
      this.chars -= oldest.length;
    }
    return val;
  }

  clear(): void { this.map.clear(); this.chars = 0; }
}
