// Microbenchmarks: the ruler M12b's optimisations are measured against.
//
// The requirement is ">= 0.5x the C reference", and that sentence is unverifiable without
// a fixed set of programs, a fixed repetition count and a machine-readable output. Every
// case here is *deterministic* — it prints a checksum that both engines must agree on, so a
// timing that looks good because the work was skipped fails loudly instead of winning.
//
// What is measured, and why these cases rather than "one big loop":
//
//  * **dispatch** — an empty loop and a property-free arithmetic loop. This is the floor:
//    if raw bytecode dispatch is slow, nothing above it can be fast, and it is the part an
//    inline cache cannot help.
//  * **property access** — monomorphic `o.x`, polymorphic `o.x` over two hidden shapes, and
//    a method call `o.m()`. This is what an inline cache exists for, and the ratio between
//    the monomorphic and polymorphic cases is the cache's report card.
//  * **arrays** — indexed read/write, `push`, and `map`. The element path bypasses the
//    property table, so it has its own costs.
//  * **calls** — recursion (`fib`) and a plain call in a loop. Frame setup dominates here.
//  * **strings** — concatenation in a loop, which is where a rope would show up.
//  * **objects** — allocation and field initialisation, which is where the collector's
//    bookkeeping shows up.
//
// Each case is a function so it cannot be constant-folded away, and each is called from a
// single driver that takes the case name on `scriptArgs[1]` and the iteration count on
// `scriptArgs[2]`. That shape means the harness can run *one* case per process (no
// cross-case warm-up effects) and can scale the count down on a slow machine.

var GLOBAL_A = 1, GLOBAL_B = 2;
// Written by `global:write`; a global `var`, which is what the store path has to find.
var GLOBAL_COUNTER = 0;

var CASES = {
    // -- dispatch ---------------------------------------------------------
    "dispatch:empty-loop": function (n) {
        var total = 0;
        for (var i = 0; i < n; i++) total += 1;
        return total;
    },
    "dispatch:arith": function (n) {
        var a = 1, b = 2, c = 3;
        for (var i = 0; i < n; i++) {
            a = (a + b) ^ c;
            b = (b + c) ^ a;
            c = (c + a) ^ b;
        }
        return a + b + c;
    },

    // -- property access --------------------------------------------------
    "property:monomorphic": function (n) {
        var shape = { x: 1, y: 2 };
        var total = 0;
        for (var i = 0; i < n; i++) total += shape.x + shape.y;
        return total;
    },
    "property:polymorphic": function (n) {
        var a = { x: 1, y: 2 };
        var b = { x: 3, y: 4, z: 5 };
        var total = 0;
        for (var i = 0; i < n; i++) {
            var o = (i & 1) ? a : b;
            total += o.x + o.y;
        }
        return total;
    },
    "property:method-call": function (n) {
        var counter = {
            value: 0,
            add: function (by) { this.value += by; return this.value; }
        };
        for (var i = 0; i < n; i++) counter.add(1);
        return counter.value;
    },

    // -- globals ----------------------------------------------------------
    //
    // A `var` global is a property of the global object, so a read walks the prototype
    // chain — and `call:recursion` spent a fifth of its time there, because `fib`'s
    // recursive call is `get_var fib`. This case gives that path a score of its own
    // instead of letting it hide inside the call cases.
    "global:read": function (n) {
        var total = 0;
        for (var i = 0; i < n; i++) total += GLOBAL_A + GLOBAL_B;
        return total;
    },
    "global:write": function (n) {
        // The store half, which `global:read` cannot see: assigning to a global `var` used
        // to convert the name to a property key (two allocations) and scan the global
        // object's whole table — every builtin included — on each iteration. Measured with
        // a counter, a 5-million-iteration loop assigning to a global made 20,000,036
        // `own_property_key` calls, against 32 for the same loop over a local.
        GLOBAL_COUNTER = 0;
        for (var i = 0; i < n; i++) GLOBAL_COUNTER = GLOBAL_COUNTER + 1;
        return GLOBAL_COUNTER;
    },

    // -- arrays -----------------------------------------------------------
    "array:indexed": function (n) {
        var values = [];
        for (var i = 0; i < 64; i++) values[i] = i;
        var total = 0;
        for (var j = 0; j < n; j++) total += values[j & 63];
        return total;
    },
    "array:push": function (n) {
        var values = [];
        for (var i = 0; i < n; i++) values.push(i);
        return values.length;
    },
    "array:map": function (n) {
        var values = [1, 2, 3, 4, 5, 6, 7, 8];
        var total = 0;
        for (var i = 0; i < n; i++) {
            total += values.map(function (v) { return v + 1; })[0];
        }
        return total;
    },

    // -- calls ------------------------------------------------------------
    "call:recursion": function (n) {
        // The classic: call overhead plus frame setup, and nothing else.
        function fib(k) { return k < 2 ? k : fib(k - 1) + fib(k - 2); }
        return fib(n);
    },
    "call:loop": function (n) {
        function add(a, b) { return a + b; }
        var total = 0;
        for (var i = 0; i < n; i++) total = add(total, 1);
        return total;
    },

    // -- strings ----------------------------------------------------------
    "string:concat": function (n) {
        var text = "";
        for (var i = 0; i < n; i++) text += "abc";
        return text.length;
    },

    // -- objects ----------------------------------------------------------
    "object:allocate": function (n) {
        var last = 0;
        for (var i = 0; i < n; i++) {
            var record = { a: i, b: i + 1, c: i + 2 };
            last = record.a + record.b + record.c;
        }
        return last;
    }
};

// The iteration count each case defaults to. Chosen so one run of `scripts/bench.sh` takes
// about a second per engine per case on this machine: long enough that timer noise is a few
// percent, short enough that the whole suite is usable in a loop.
var DEFAULTS = {
    "dispatch:empty-loop": 20000000,
    "dispatch:arith": 5000000,
    "property:monomorphic": 5000000,
    "property:polymorphic": 5000000,
    "property:method-call": 2000000,
    "global:read": 5000000,
    "global:write": 5000000,
    "array:indexed": 5000000,
    "array:push": 1000000,
    "array:map": 200000,
    "call:recursion": 27,
    "call:loop": 2000000,
    "string:concat": 200000,
    "object:allocate": 1000000
};

function main() {
    var name = scriptArgs[1];
    var iterations = scriptArgs[2] ? +scriptArgs[2] : undefined;
    if (name === "list") {
        for (var key in CASES) console.log(key);
        return;
    }
    if (name === "defaults") {
        // The iteration counts on their own, without running anything: the harness reads
        // them once to size a run, and discovering them by *running* each case at its full
        // count made `BENCH_MODE=check` take as long as a timing run.
        for (var key in DEFAULTS) console.log(key + " " + DEFAULTS[key]);
        return;
    }
    var fn = CASES[name];
    if (!fn) {
        console.log("unknown case: " + name);
        return;
    }
    if (iterations === undefined) iterations = DEFAULTS[name];

    // Time the case, and print `name iterations checksum milliseconds`. The checksum is what
    // makes a fast run untrustworthy-proof: both engines must print the same number, so a
    // case that was optimised into doing nothing is caught by `bench.sh` rather than
    // celebrated.
    var started = Date.now();
    var checksum = fn(iterations);
    var elapsed = Date.now() - started;
    console.log(name + " " + iterations + " " + checksum + " " + elapsed);
}

main();
