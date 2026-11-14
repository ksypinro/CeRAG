package com.shop.service;

import com.shop.model.User;
import com.shop.model.*;
import java.util.List;

public class UserService {
    private final Repo repo = new Repo();  // @link src/main/java/com/shop/service/Repo.java#Repo

    public User create(String name) {
        User u = User.of(name);  // @link src/main/java/com/shop/model/User.java#User, src/main/java/com/shop/model/User.java#User.of
        u.save();  // @cand src/main/java/com/shop/model/Entity.java#Entity.save
        repo.store(u);  // @link src/main/java/com/shop/service/UserService.java#UserService.repo @cand src/main/java/com/shop/service/Repo.java#Repo.store
        log(name);  // @link src/main/java/com/shop/service/UserService.java#UserService.log
        Named n = u;  // @link src/main/java/com/shop/model/Named.java#Named
        List<User> all = List.of(u);  // @link src/main/java/com/shop/model/User.java#User
        return u;
    }

    private void log(String s) {}
}
