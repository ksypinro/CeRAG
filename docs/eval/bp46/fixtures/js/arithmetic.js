export function increment(value) {
  return value + 1;
}

export function twice(value) {
  return increment(increment(value));
}
