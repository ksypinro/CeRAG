package com.shop.service;

import com.shop.model.User;

class Repo {
    void store(User u) {
        this.flush();  // @link src/main/java/com/shop/service/Repo.java#Repo.flush
    }
    void flush() {}
}
