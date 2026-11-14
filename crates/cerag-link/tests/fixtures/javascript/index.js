import { emptyCart, Cart, version } from './lib/index.js';
import lodash from 'lodash';

function helper(x) { return x; }

export function run() {
  const c = emptyCart();  // @link lib/cart.js#emptyCart
  c.add(helper(1));  // @link index.js#helper
  version();  // @link lib/index.js#version
  const d = new Cart();  // @link lib/cart.js#Cart
  d.total();  // @cand lib/cart.js#Cart.total
  lodash.map([], helper);  // @link index.js#helper
}
class Special extends Cart {
  total() { return super.total() + 1; }  // @link lib/cart.js#Cart.total
}
