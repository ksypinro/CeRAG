export class Cart {
  constructor() { this.items = []; }
  add(item) { this.items.push(item); return this.total(); }  // @link lib/cart.js#Cart.total
  total() { return this.items.length; }
}
export function emptyCart() {
  return new Cart();  // @link lib/cart.js#Cart
}
