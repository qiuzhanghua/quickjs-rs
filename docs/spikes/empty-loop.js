// The loop the two spikes and the next (Linux) measurement are about: the body of
// `scripts/bench/microbench.js`'s `dispatch:empty-loop` case, run once at its default
// iteration count so `perf stat -e instructions,cycles` can see it.
//
//   ./target/release/qjs docs/spikes/empty-loop.js
//
// Four fused records per iteration: `LtLocArgJump`, `AddImmLoc`, `PostIncLoc`, `Goto`.
function loop(n) {
    var total = 0;
    for (var i = 0; i < n; i++) total += 1;
    return total;
}

loop(20000000);
