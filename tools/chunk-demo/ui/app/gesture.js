// The reading surface reads a swipe across the page and a tap on it, and tells them apart by distance alone.
const TAP_SLOP = 10;
const SWIPE_MIN = 55;
const SWIPE_MAX_DRIFT = 70;

/** A finger that moved less than the slop tapped, one that crossed the width swiped, and a wobble did neither. */
export function gestureOf(from, to) {
  const dx = to.x - from.x;
  const dy = to.y - from.y;
  if (Math.abs(dx) < TAP_SLOP && Math.abs(dy) < TAP_SLOP) return "tap";
  if (Math.abs(dx) < SWIPE_MIN || Math.abs(dy) > SWIPE_MAX_DRIFT) return null;
  return dx < 0 ? "left" : "right";
}

/** A finger is still one finger: a second touch is a pinch or a two-finger scroll, and neither turns a page. */
export function isSingleTouch(touchCount) {
  return touchCount === 1;
}

const CENTRE = 0.25;
const EDGE = 0.75;

/** Three columns across the page: the edges turn it and the middle shows the bar. */
export function tapZone(x, width) {
  const at = width > 0 ? x / width : CENTRE + 0.01;
  if (at < CENTRE) return "prev";
  if (at > EDGE) return "next";
  return "bar";
}
