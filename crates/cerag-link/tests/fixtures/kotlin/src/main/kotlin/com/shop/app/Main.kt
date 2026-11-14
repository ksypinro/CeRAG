package com.shop.app

import com.shop.model.makeUser
import com.shop.model.User

class App {
    fun run() {
        val u = makeUser("a")  // @link src/main/kotlin/com/shop/model/User.kt#makeUser
        u.save()  // @cand src/main/kotlin/com/shop/model/User.kt#Entity.save
        helper()  // @link src/main/kotlin/com/shop/app/Main.kt#App.helper
        val v = User("b")  // @link src/main/kotlin/com/shop/model/User.kt#User
        greet(v)  // @link src/main/kotlin/com/shop/app/Util.kt#greet
        println("x")  // @none
    }
    fun helper() {}
}
