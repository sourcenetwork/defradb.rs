import { test } from "node:test";
import assert from "node:assert/strict";
import { gestureOf, isSingleTouch, tapZone } from "../ui/app/gesture.js";

const W = 390;

test("a finger that barely moved tapped the page", () => {
  assert.equal(gestureOf({ x: 200, y: 400 }, { x: 204, y: 403 }), "tap");
  assert.equal(gestureOf({ x: 200, y: 400 }, { x: 200, y: 400 }), "tap");
});

test("a swipe to the left turns forward and a swipe to the right turns back", () => {
  assert.equal(gestureOf({ x: 300, y: 400 }, { x: 200, y: 405 }), "left");
  assert.equal(gestureOf({ x: 90, y: 400 }, { x: 190, y: 398 }), "right");
});

test("a wobble too short to be a swipe and too long to be a tap does nothing", () => {
  assert.equal(gestureOf({ x: 200, y: 400 }, { x: 240, y: 400 }), null);
});

test("a horizontal drag that also travelled down the page is a scroll, not a page turn", () => {
  assert.equal(gestureOf({ x: 300, y: 200 }, { x: 200, y: 290 }), null);
});

test("the middle of the page shows the bar and the edges turn it", () => {
  assert.equal(tapZone(10, W), "prev");
  assert.equal(tapZone(380, W), "next");
  assert.equal(tapZone(195, W), "bar");
  assert.equal(tapZone(97, W), "prev");
  assert.equal(tapZone(98, 392), "bar");
  assert.equal(tapZone(292, W), "bar");
  assert.equal(tapZone(293, W), "next");
  assert.equal(tapZone(98, 410), "prev");
});

test("an unmeasured page falls to the middle rather than turning itself", () => {
  assert.equal(tapZone(0, 0), "bar");
});

test("a second finger makes it a pinch, and a pinch never turns a page", () => {
  assert.equal(isSingleTouch(1), true);
  assert.equal(isSingleTouch(2), false);
  assert.equal(isSingleTouch(0), false);
});
