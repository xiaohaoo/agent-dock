export function formatUTC(timestamp: number): string {
  const date = new Date(timestamp);
  return Number.isNaN(date.getTime()) ? "时间未知" : date.toISOString().replace("T", " ").replace(".000Z", "Z");
}
