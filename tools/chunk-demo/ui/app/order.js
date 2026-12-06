const time = (t) => (t ? new Date(t).getTime() : -Infinity);

/** Read books first, by last read; then unread ones by upload date, with books that have none last. */
export function recentOrder(a, b) {
  if (a.updatedAt || b.updatedAt) return time(b.updatedAt) - time(a.updatedAt) || 0;
  if (!a.addedAt && !b.addedAt) return 0;
  return time(b.addedAt) - time(a.addedAt) || 0;
}
