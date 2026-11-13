package com.acme.cart

import kotlin.math.max
import com.acme.model.*
import com.acme.util.Logger as Log

/** A shopping cart. */
class Cart(private val owner: String) : Base(), Countable {
    private val items = mutableListOf<Item>()

    fun add(item: Item): Boolean {
        val ok = items.add(item)
        Log.info("added")
        return ok
    }

    internal fun total(): Int = items.sumOf { it.price }

    companion object Factory {
        fun empty(): Cart = Cart("")
    }
}

interface Countable {
    fun count(): Int
}

enum class Size { SMALL, LARGE }

object Registry {
    val carts = mutableMapOf<String, Cart>()
}

typealias CartId = String

fun main() {
    val c = Cart.empty()
    println(max(1, 2))
}
