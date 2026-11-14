package com.shop.app

import com.shop.model.User

fun greet(u: User): String = "hi " + u.name  // @link src/main/kotlin/com/shop/model/User.kt#User @cand src/main/kotlin/com/shop/model/User.kt#User.name
