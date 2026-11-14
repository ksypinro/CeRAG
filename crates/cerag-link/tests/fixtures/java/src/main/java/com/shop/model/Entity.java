package com.shop.model;

public abstract class Entity {
    public abstract boolean validate();
    public boolean save() {
        return validate();  // @link src/main/java/com/shop/model/Entity.java#Entity.validate
    }
}
