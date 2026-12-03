// Enumerates the engine's builtin surface: one line per (object, own member, kind).
// Deliberately an IIFE: any `var` left on globalThis would be enumerated below and
// would differ between engines for reasons that have nothing to do with the surface.
(function () {
  // Host globals (the CLI, not the engine) and the two features this project decided
  // not to ship (M8.5: no threads, so no Atomics/SharedArrayBuffer). Excluded on both
  // sides — see the EXCLUDED comment in scripts/builtin-surface.py.
  var SKIP = { Atomics: 1, SharedArrayBuffer: 1, __loadScript: 1, __gc: 1, performance: 1 };
  var lines = [];
  function kindOf(d) {
    if (d.get || d.set) return "accessor";
    if (typeof d.value === "function") return "function";
    if (d.value === null || typeof d.value !== "object") return "data";
    return "object";
  }
  function describe(label, obj) {
    if (obj === null || (typeof obj !== "object" && typeof obj !== "function")) return;
    var names = Object.getOwnPropertyNames(obj).sort();
    for (var i = 0; i < names.length; i++) {
      var d = Object.getOwnPropertyDescriptor(obj, names[i]);
      lines.push(label + "\t" + names[i] + "\t" + kindOf(d));
    }
  }
  var globals = Object.getOwnPropertyNames(globalThis).sort();
  for (var i = 0; i < globals.length; i++) {
    if (SKIP[globals[i]]) continue;
    var value = globalThis[globals[i]];
    if (typeof value === "function") {
      describe(globals[i], value);
      if (value.prototype !== null && typeof value.prototype === "object") {
        describe(globals[i] + ".prototype", value.prototype);
      }
    } else if (value !== null && typeof value === "object") {
      describe(globals[i], value);
    }
  }
  // Prototypes with no global name. These two expressions resolve to the same object in
  // both engines; the ones reached through a generator/async-generator object do *not*
  // (our chain from a generator instance differs in depth), so they are left out rather
  // than turned into noise that hides the real differences.
  describe("%TypedArray%.prototype", Object.getPrototypeOf(Int8Array.prototype));
  describe("%IteratorPrototype%", Object.getPrototypeOf(Object.getPrototypeOf([][Symbol.iterator]())));
  print(lines.join("\n"));
})();
