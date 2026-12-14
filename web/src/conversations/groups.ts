// The history list's day groups, by local calendar day.

export type Bucket = "today" | "yesterday" | "week" | "older";
export const BUCKETS: Bucket[] = ["today", "yesterday", "week", "older"];

/** Which group a conversation updated at `updated` (Unix seconds; 0 when unknown, kept with today) falls in. */
export function bucketOf(updated: number, now: Date): Bucket {
  const start = (daysBack: number) => new Date(now.getFullYear(), now.getMonth(), now.getDate() - daysBack).getTime() / 1000;
  if (!updated || updated >= start(0)) return "today";
  if (updated >= start(1)) return "yesterday";
  return updated >= start(7) ? "week" : "older";
}

/** `items` in their day groups, newest group first, each keeping the order it was given; empty groups left out. */
export function groupByDay<T extends { updated: number }>(items: T[], now: Date): [Bucket, T[]][] {
  const groups = new Map<Bucket, T[]>(BUCKETS.map((b) => [b, []]));
  for (const it of items) groups.get(bucketOf(it.updated, now))!.push(it);
  return [...groups].filter(([, xs]) => xs.length > 0);
}
