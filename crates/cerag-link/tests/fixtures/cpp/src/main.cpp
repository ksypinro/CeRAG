#include "shape.hpp"
#include <iostream>

static void report(double v) { std::cout << v; }  // @none

int main() {
  geo::Circle c(1.0);  // @link src/main.cpp#geo, src/shape.hpp#geo, src/shape.hpp#geo::Circle
  double t = geo::total(c, c);  // @link src/main.cpp#geo, src/shape.hpp#geo, src/shape.hpp#geo::total
  report(t);  // @link src/main.cpp#report
  return 0;
}

namespace geo {
double sum_area(const Circle &c) {  // @link src/shape.hpp#geo::Circle
  return total(c, c) + c.twice();  // @link src/shape.hpp#geo::total @cand src/shape.hpp#geo::Shape::twice
}
}  // namespace geo
