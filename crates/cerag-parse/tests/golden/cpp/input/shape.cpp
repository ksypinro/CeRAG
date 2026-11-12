#include <vector>
#include "shape.hpp"

namespace geo {

/// A shape.
class Shape {
public:
    Shape();
    virtual ~Shape();
    virtual double area() const = 0;
    int id;
};

struct Point { double x, y; };

using Points = std::vector<Point>;

double total(const Points& ps);

}  // namespace geo

geo::Shape::Shape() : id(0) {}

double geo::total(const geo::Points& ps) {
    double sum = 0;
    for (const auto& p : ps) { sum += p.x; }
    return sum;
}

template <typename T>
T clamp(T v, T lo, T hi) {
    return std::max(lo, std::min(v, hi));
}

enum class Color { Red, Green };
