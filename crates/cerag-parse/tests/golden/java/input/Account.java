package com.acme.bank;

import java.util.List;
import java.util.*;
import static java.lang.Math.max;

/**
 * A bank account.
 */
public class Account extends Entity implements Comparable<Account>, Serializable {
    private static final long serialVersionUID = 1L;
    protected List<String> owners;

    public Account(String owner) {
        this.owners = List.of(owner);
    }

    /** Current balance. */
    public long balance() {
        long total = compute(owners);
        return max(total, 0);
    }

    private long compute(List<String> xs) {
        return xs.size();
    }

    enum Kind { CHECKING, SAVINGS }

    interface Listener {
        void changed(Account a);
    }

    record Snapshot(long amount) {}
}
