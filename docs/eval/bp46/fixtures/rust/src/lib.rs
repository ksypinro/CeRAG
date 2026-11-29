pub fn increment(value: u32) -> u32 {
    value + 1
}

pub fn twice(value: u32) -> u32 {
    increment(increment(value))
}

#[test]
fn test_twice() {
    assert_eq!(twice(40), 42);
}
