import Foundation

public protocol Shape {
    func area() -> Double
}

struct Circle: Shape {
    let r: Double
    func area() -> Double { return 3.14 * r * r }
}

final class Store {
    private func load() {}
}

enum Unit { case cm, mm }
