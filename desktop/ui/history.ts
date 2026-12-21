export function historyFilter<T>(key: (row: T) => string, searchable: (row: T) => string) {
  return (rows: readonly T[], query: string, pins: ReadonlySet<string> | null): T[] => {
    const terms = query.toLocaleLowerCase().match(/\S+/g);
    if (!terms && !pins?.size) return rows.slice();
    const pinned: T[] = [];
    const matching: T[] = [];
    for (const row of rows) {
      if (terms) {
        const text = searchable(row).toLocaleLowerCase();
        if (!terms.every(term => text.includes(term))) continue;
      }
      if (pins?.size && pins.has(key(row))) pinned.push(row);
      else matching.push(row);
    }
    return pinned.length ? pinned.concat(matching) : matching;
  };
}

const relativeUnits = [[60, 'm'], [24, 'h'], [30, 'd'], [12, 'mo']] as const;

export function formatRelativeTime(timestampMs: number, nowMs: number): string {
  if (!Number.isFinite(timestampMs) || timestampMs <= 0) return 'unknown time';
  const seconds = Math.max(0, Math.floor((nowMs - timestampMs) / 1_000));
  if (seconds < 45) return 'just now';
  let amount = Math.floor(seconds / 60);
  for (const [limit, unit] of relativeUnits) {
    if (amount < limit) return `${amount}${unit} ago`;
    amount = Math.floor(amount / limit);
  }
  return `${amount}y ago`;
}
