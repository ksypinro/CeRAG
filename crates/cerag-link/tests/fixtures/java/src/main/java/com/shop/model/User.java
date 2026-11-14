package com.shop.model;

public class User extends Entity implements Named {
    private String name;
    public boolean validate() { return name != null; }
    public String name() { return name; }
    public static User of(String n) {
        User u = new User();  // @link src/main/java/com/shop/model/User.java#User
        return u;
    }
}
