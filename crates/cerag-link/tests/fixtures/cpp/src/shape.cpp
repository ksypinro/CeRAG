#include "shape.hpp"
#include <vector>

namespace geo {
double total(const Shape &a, const Shape &b) {
  return a.area() + b.area();  // @cand src/shape.hpp#geo::Shape::area
}
}  // namespace geo
