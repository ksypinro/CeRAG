package com.shop.model

open class Entity {
    open fun validate(): Boolean = true
    fun save(): Boolean = validate()  // @link src/main/kotlin/com/shop/model/User.kt#Entity.validate
}

class User(val name: String) : Entity() {
    override fun validate(): Boolean = name.isNotEmpty()
}

fun makeUser(name: String): User = User(name)  // @link src/main/kotlin/com/shop/model/User.kt#User
