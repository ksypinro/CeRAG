#pragma once
namespace geo {
class Shape {
 public:
  virtual double area() const = 0;
  double twice() const { return 2 * area(); }  // @link src/shape.hpp#geo::Shape::area
};
class Circle : public Shape {
 public:
  explicit Circle(double r) : r_(r) {}
  double area() const override { return 3.14 * r_ * r_; }
 private:
  double r_;
};
double total(const Shape &a, const Shape &b);
}  // namespace geo
