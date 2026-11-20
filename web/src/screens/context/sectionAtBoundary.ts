/**
 * The section the header should show for a scroll position: the last one whose top edge has reached the boundary
 * (a few px under the scroller's top). `tops` are in page order; none reached yet gives null, so the header keeps
 * what it shows.
 */
export function sectionAtBoundary<T extends string>(tops: readonly { name: T; top: number }[], boundary: number): T | null {
  let current: T | null = null;
  for (const s of tops) if (s.top <= boundary) current = s.name;
  return current;
}
