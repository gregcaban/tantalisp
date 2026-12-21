# Lazy sequences: test plan

Acceptance tests for the lazy-sequences proposal (`proposals/lazy-seqs.md`,
a gitignored symlink that exists only in the main checkout; status
*proposed, not started*), written before the implementation. They cover the
prerequisites P1–P5 and phases V1–V6. V7 is documentation and V8 (typed
views) needs its own proposal; neither has tests here.

The tests are written against the **final state**. The branch sits on
`feat/startup` (403264b); the tests were written on `feat/atoms` and rebased.
On that base they fail, except the ones named `guard_…`, which pin behaviour
that already works and must survive the change, and one perf test that
happens to hold already (`perf_a_fused_pipeline_costs_a_small_factor_…`; the
table counts it with the guards). A phase is done when its tests pass and no
guard has gone red.

| | tests | of which guards | fails today |
| --- | --- | --- | --- |
| `tests/lazy_prereqs.rs` (P1, P2, P3, P5) | 23 | 5 | 18 |
| `tests/lazy_sources.rs` (V1) | 21 | 4 | 17 |
| `tests/lazy_views.rs` (V2) | 54 | 10 | 44 |
| `tests/lazy_diagnostics.rs` (V3) | 26 | 10 | 16 |
| `tests/lazy_reduced.rs` (V4) | 10 | 0 | 10 |
| `tests/lazy_for.rs` (V5) | 13 | 1 | 12 |
| `tests/lazy_seq_cell.rs` (V6) | 30 | 0 | 30 |
| `tests/lazy_session.rs` (traps across forms: V2, V6, P5) | 8 | 0 | 8 |
| `tests/lazy_perf.rs` (cost ratios) | 10 | 2 | 8 |
| `src/codegen/codegen/codegen_test.rs` (refcounts: gate 17, P2) | 6 | 0 | 6 |
| **total** | **201** | **32** | **169** |

Plus seven benchmark programs under `benchmarks/suite/lz*/`, tag `lazyseq`.

## 1. Running

```bash
cargo build --release
TANTALISP_BIN=target/release/tantalisp cargo test --test 'lazy_*'     # everything in tests/
TANTALISP_BIN=target/release/tantalisp cargo test --test lazy_views v2_take
cargo test --test lazy_session -- --test-threads=1                     # in-process
cargo test --lib lazy_seq -- --test-threads=1                          # the refcount tests
cargo test --test benchmark_results -- --test-threads=1                # each benchmark's answer
cargo run -p tbench --release -- run --suite lazyseq                   # the benchmarks
```

- Each test starts the real binary. On `feat/startup` that is cheap: with the
  release build, the suites that only fail fast finish in a few seconds
  (`lazy_sources`, 21 tests, 1.3 s on 8 threads). On `feat/atoms` each child
  took about ten seconds to load the prelude; ignore any older note that
  budgets for that. `TANTALISP_BIN` points the suite at a prebuilt binary, so
  rebuild it before a run or the tests see a stale one. Tests run in parallel
  safely, because each is its own process.
- `tests/benchmark_results.rs` (from `feat/startup`) fails when a benchmark in
  `benchmarks/suite` has no test. The seven `lz*` programs are registered
  there; `lzcached` and `lzfor` fail in it until V6 and V5.
- `lazy_perf` must be run against the release binary. It measures one child
  at a time whatever `--test-threads` is.
- `TANTALISP_TEST_PREAMBLE=file.tlsp` evaluates a file of definitions before
  every program. The records of §6 and §7 can be written as plain `deftype`s
  in user code, so a phase can be tried against the suite before it is in
  `core.tlsp`.

## 2. How a test is built

A test is a Tantalisp **program in a string** and an assertion on what it
printed. The harness is `tests/common/lazy.rs`.

| helper | asserts |
| --- | --- |
| `prints(src, &[lines])` | the program runs to its end and prints exactly these lines |
| `traps(src, &[needles])` | the program ends in a clean error (exit code 1) whose message contains each needle; a signal or a hang fails |
| `diagnoses(src, &[needles])` | it runs, and one `warning:`/`hint:` line on stderr contains every needle |
| `silent(src)` | it runs and the compiler says nothing |
| `max_rss_bytes(src)` | peak RSS, through `/usr/bin/time` |
| `alloc_count(src)` | the process's allocation count, through `GC_DEBUG` |
| `printed_ints(src)` | the printed lines as integers (timings, counters) |

Why a child process for everything:

- What these tests guard against is a segfault (`cons` onto a seq), a stack
  overflow (deep free, stacked views) or a hang (an eager `filter` over
  `(range)`). None can be caught in process, and a hang needs a timeout.
- The harness appends a marker line to every program. A program that stops
  early, for any reason, is reported with its exit status, stdout and stderr.

Three program fragments recur:

- **`COUNTERS`**: `cinc` and `ceven?`, which count their calls in atoms.
  Laziness, once-per-element and caching are all asserted as call counts.
- **`PROBE`**: a user sequence type `Src` that reports how it was consumed.
  `steps` counts `first`/`rest` on it, `reductions` counts calls of its
  `Reducible` row, `items` counts elements its loop handed out. "Fused" is
  asserted as `steps=0 reductions=1`: the source's own loop ran and no cursor
  was stepped. This makes fusion a deterministic, in-language assertion.
- **`WALK`**: a hand-written `empty?`/`first`/`rest` loop, the consumer that
  must *not* be fused. It begins with `(seq coll)`, as every prelude consumer
  does (finding 12 in §9 is why that matters).

Conventions:

- A test name starts with its phase (`p2_`, `v4_`), or `guard_` + phase.
- A test batches the checks that belong together. This was done when each
  process paid a ten-second prelude load; the load is now cheap, and the
  batching stays. Its cost: the first failing form hides the rest of that
  program, so a batched test can be split if that gets in the way.
- Where the proposal gives a message "in substance", the test matches a few
  words of it, case ignored. The words are listed in §6.

## 3. Coverage by phase

### P1: iterative free (§3.5(b), §11)

| requirement | test |
| --- | --- |
| a 2 000 000-element list is dropped, as a temporary and as a global | `p1_a_two_million_element_list_…` |
| every payload that can lead back to its own type: record fields, atom contents, closure captures, vector elements | `p1_a_long_chain_of_records_…`, `…_of_atoms_…`, `…_of_closures_…`, `p1_deeply_nested_vectors_…` |
| a worklist free stops at a cell someone else holds | `p1_a_shared_tail_survives_the_release_of_one_owner` |
| a realized lazy chain is dropped (gate 18) | `v6_gate_18_…`, `v6_a_realized_cached_view_is_dropped_…` |

### P2: `cons` and the `Cons` record (§3.5(a), §8)

One test per row of §8's table, and the invariant it buys.

| tail | test |
| --- | --- |
| a seq record | `p2_cons_onto_a_vector_seq_is_a_proper_sequence`, `p2_cons_onto_a_non_list_seq_is_a_cons_record` |
| a `Vector`, `String`, `Map`, `Set` | `p2_cons_onto_a_collection_conses_onto_its_seq` |
| `List<T>` or the empty list | `guard_p2_cons_onto_a_list_is_still_a_list` |
| a non-seq scalar | `guard_p2_cons_onto_a_scalar_is_still_an_improper_cell` |
| `Any` | `p2_cons_with_an_untyped_tail_chooses_at_runtime` |
| `Cons` onto `Cons`, onto a user `Seq` type, as a pipeline source | `p2_a_cons_is_a_seq_like_any_other` |
| a value typed `List<T>` is never a record | `p2_a_value_typed_list_is_never_a_record` |
| consing onto a view neither realizes nor caches it | in `v2_no_transformer_calls_anything_when_it_is_built` |
| `Cons` holds its head and tail exactly once | `a_cons_record_holds_its_head_and_tail_once` (lib) |
| quasiquote still splices real lists once `concat` is a view | `guard_p2_macro_expansion_still_splices_real_lists` |

### P3: sequential `=` (§3.5(d), §12)

| requirement | test |
| --- | --- |
| list, vector, vector seq, string seq: equal by elements, nested too | `p3_sequential_values_are_equal_when_their_elements_are` |
| length or element differs | `guard_p3_sequential_values_differ_by_length_or_element` |
| `!=` and `not=` move with `=` | `p3_not_equal_is_the_negation_of_equal` |
| a string, map, set, scalar, nil is not sequential | `guard_p3_a_sequence_is_not_equal_to_a_non_sequential_value` |
| `Cons` | `p3_a_cons_is_equal_to_the_list_with_its_elements` |
| sources; finite against infinite answers | `v1_sources_are_equal_to_sequences_with_their_elements` |
| views; stops at the first difference (counted) | `v2_views_are_equal_by_their_elements` |
| `LazySeq` | in `v6_a_lazy_seq_is_a_seq_like_any_other` |

### P5: stacked layers trap (§11)

| requirement | test |
| --- | --- |
| 20 000 stacked `concat` layers: a clean error that names `doall` | `p5_twenty_thousand_stacked_views_…` |
| the filter-on-filter sieve | `p5_the_filter_on_filter_sieve_is_a_trap_not_a_crash` |
| a few hundred layers just work | `p5_a_few_hundred_stacked_views_just_work` |
| the trap is ordinary: the next form runs | `p5_a_stack_depth_trap_leaves_the_session_usable` (session) |

### V1: source cursors (§6, §12; gates 1–3)

| requirement | test |
| --- | --- |
| `(range)` | `v1_range_with_no_argument_is_the_naturals` |
| `(range n)`, `(range a b)`, `(range a b step)`, negative step | `v1_range_takes_an_end_a_start_and_a_step` |
| empty ranges; `first` of one traps | `v1_an_empty_range_is_an_empty_seq`, `guard_v1_first_of_an_empty_range_traps` |
| O(1) to create and to count, at a billion | `v1_a_range_is_created_in_constant_time_…` |
| a cursor is immutable | `guard_v1_a_range_is_an_immutable_cursor` |
| elements infer `Int` | `v1_range_elements_are_ints_to_the_type_system` |
| five million: `count`, `reduce`, flat RSS (gate 2; §3.5(c)) | `v1_a_range_reduces_and_counts_at_five_million`, `v1_reducing_a_range_takes_constant_memory` |
| a billion-element range builds nothing (gate 3) | `v1_first_match_in_a_billion_element_range_returns_at_once` |
| `iterate`: infinite; `f` runs only in `rest` | `v1_iterate_is_an_infinite_cursor`, `v1_iterate_calls_its_function_only_to_step` |
| `repeat`, `repeat-n` | `v1_repeat_is_infinite_and_repeat_n_is_bounded` |
| `cycle`; an empty collection cycles to `()` | `v1_cycle_repeats_a_collection_forever` |
| bounded `(iterate n f x)`, `(cycle n coll)` are gone | `v1_the_bounded_iterate_and_cycle_are_removed` |
| `Show`, `Eq`, record names, every consumer | `v1_sources_print_as_their_elements`, `…_are_equal_…`, `v1_sources_are_not_lists`, `v1_every_consumer_already_accepts_a_source` |

### V2: views (§5, §6, §11, §12; gates 4–10)

**Laziness and call counts**

| requirement | test |
| --- | --- |
| nothing runs when a view is built: 29 forms, every transformer of §12 (gate 4) | `v2_no_transformer_calls_anything_when_it_is_built` |
| not even `(seq coll)` | `v2_building_a_view_does_not_even_seq_its_source` |
| `first` computes one element (gate 4) | `v2_first_of_a_view_computes_one_element` |
| errors surface at consumption | `v2_an_error_in_the_function_surfaces_where_the_view_is_consumed` |
| once per element per traversal, by `reduce` and by a cursor walk (gate 5) | `guard_v2_a_full_reduce_…`, `guard_v2_a_full_cursor_walk_…` |
| the same for `remove`, `keep`, `map-indexed`, `mapcat`, `take-while`, `drop-while`, `map2` | `v2_each_transformer_calls_its_function_once_per_element_it_needs` |
| printing traverses once | `v2_printing_a_view_traverses_it_once` |
| twice is twice (gate 6) | `v2_twice_is_twice` |
| one cursor, `first` twice: `f` twice | `v2_one_cursor_asked_for_first_twice_computes_twice` |
| an impure view is not `=` to itself | `v2_a_view_over_an_impure_function_is_not_equal_to_itself` |
| no chunking: `first` over a vector runs `f` once; `chunked-seq?` is false | `v2_no_chunking_…`, `guard_v2_the_chunk_functions_are_not_defined` |

**Elements.** One test per family. Each has finite input, empty input, edge
arguments and at least one infinite source, so none can pass on an eager
implementation.

| family | test |
| --- | --- |
| `map`, `map2` | `v2_map`, `v2_map2_walks_two_collections_…` |
| `filter` `remove` `keep` `keep-indexed` `map-indexed` | `v2_filter_remove_keep` |
| `mapcat` (infinite outer and inner) | `v2_mapcat_is_lazy_in_the_outer_and_the_inner_sequence` |
| `concat` (0 to 3 arguments, nested, infinite) | `v2_concat_is_a_view_over_any_number_of_collections` |
| `take` `drop` | `v2_take_and_drop`, `v2_take_never_steps_…`, `v2_take_computes_exactly_…` |
| `take-while` `drop-while` `take-nth` | `v2_take_while_drop_while_take_nth` |
| `interleave` `interpose` | `v2_interleave_and_interpose` |
| `partition` `partition-all` `partition-by` | `v2_partition_family` |
| `distinct` `dedupe` (state per traversal) | `v2_distinct_and_dedupe_keep_their_state_in_the_cursor` |
| `flatten` `tree-seq` | `v2_flatten_and_tree_seq` |
| `rest` | `v2_rest_of_a_list_is_a_list_and_rest_of_a_view_is_a_cursor` |
| `reverse` `sort` `sort-by` answer a `List` | `guard_v2_what_cannot_be_lazy_…` |

**Consumers**

| requirement | test |
| --- | --- |
| gate 10, verbatim | `v2_gate_10_everything_is_a_seq` |
| `count` is the element count for 34 view and cursor shapes | `v2_count_is_the_number_of_elements_never_the_number_of_fields` |
| `count` of a map over a `Counted` source calls nothing | `v2_count_of_a_map_over_a_counted_source_calls_nothing` |
| `=` | `v2_views_are_equal_by_their_elements` |
| `nth`, `last`, `second`; out of range traps | `v2_nth_last_second_walk_a_view`, `guard_v2_nth_past_the_end_…`, `guard_v2_first_of_an_empty_view_traps` |
| `reduce` `into` `mapv` `filterv` `frequencies` `group-by` `some` `every?` `any` `all` `sum` | `v2_reducing_consumers_accept_a_view` |
| `println`, `str`, nested in a vector, list and map | `v2_a_view_prints_as_its_elements_everywhere` |
| `doall`: a new list for a view, itself for a collection | `v2_doall_computes_once_…`, `v2_doall_answers_a_collection_as_itself_…` |
| `dorun`, `run!` | `guard_v2_dorun_and_run_…` |
| record names; `inferred-type` answers the record | `v2_views_are_records_with_these_names` |

**Fusion, memory, stack**

| requirement | test |
| --- | --- |
| a reducing consumer runs the source's loop: 20 pipelines × consumers | `v2_a_reducing_consumer_runs_the_sources_own_loop` |
| the stateful single-source transformers too | `v2_stateful_transformers_reduce_through_their_source_too` |
| a cursor reduces over its remaining source | `v2_a_cursor_reduces_over_its_remaining_source` |
| a stepping consumer does *not* run the loop | `v2_a_stepping_consumer_walks_the_cursor_and_does_not_reduce` |
| fusion allocates no cursor (gate 9) | `v2_fusion_allocates_no_cursor` |
| constant memory, with a retaining control (gate 8) | `v2_a_fused_pipeline_runs_in_constant_memory` |
| a held view retains nothing | `v2_a_held_view_retains_nothing` |
| a view holds its function and source and nothing else | `a_view_holds_its_function_and_source_and_nothing_it_produced` (lib) |
| constant stack over long rejected runs, nine shapes (gate 7) | `v2_a_long_run_of_rejected_elements_uses_constant_stack` |
| building a collection from a long pipeline is a loop | `v2_building_a_collection_from_a_long_pipeline_is_a_loop` |
| a view has no state to poison; a redefined function is picked up | three tests in `lazy_session.rs` |
| the interpreter keeps eager lists and answers an error for the lazy forms | `guard_v2_the_interpreter_…` (2) |

### V3: diagnostics (§10; gate 11)

Each row of §10's table, with the control that must stay silent.

| situation | fires | silent |
| --- | --- | --- |
| a discarded view (`do`, `let`, fn body, top level; `map`, `filter`, `concat`, `take`, `mapcat`, `for`) | `v3_a_discarded_view_…` (3), `v3_the_classic_map_println_mistake_…` | `guard_v3_consuming_for_effect_is_silent`, `…_a_view_in_result_position_…`, `…_a_discarded_list_…` |
| a local view consumed twice | `v3_a_local_view_consumed_twice_…`, `v3_twice_traversed_warns_…` | `guard_v3_a_view_consumed_once_…`, `v3_a_realized_or_memoized_local_…` |
| `(def name <view>)` | `v3_def_of_a_view_hints_…` | `v3_def_of_a_view_over_an_infinite_source_…`, `v3_def_of_a_realized_sequence_…` |
| `(doall s)` as a statement | `v3_doall_for_effect_on_a_view_…` | `guard_v3_doall_whose_result_is_bound_…` |
| a view as a condition | `guard_v3_a_view_as_a_condition_…` | `guard_v3_asking_whether_a_view_is_empty_…` |
| a cursor walk over a view | `v3_stepping_a_view_in_a_loop_…` | `guard_v3_stepping_a_list_or_reducing_a_view_…` |
| arithmetic on a `lazy-seq` capture | `v3_arithmetic_on_a_lazy_seq_capture_…` | `v3_a_lazy_seq_body_that_annotates_its_captures_…` |
| levels (warning or hint) | `v3_each_diagnostic_has_the_level_…` | |
| fifteen lines of idiomatic lazy code; the prelude itself | | `v3_idiomatic_pipelines_say_nothing`, `guard_v3_loading_the_standard_library_…` |

### V4: `reduced` (§6; gate 12)

| requirement | test |
| --- | --- |
| `reduced`, `reduced?`, `unreduced` | `v4_reduced_is_a_wrapper_…` |
| gate 12, verbatim | `v4_gate_12_…` |
| every reducible thing stops: 36 sources, collections, views and cursors | `v4_every_reducible_loop_stops_at_reduced` |
| `rf` is not called again | `v4_the_reducing_function_is_not_called_after_…` |
| `reduce` answers the value, not the wrapper | `v4_reduce_answers_the_value_inside_…` |
| an inner reduction stopping does not stop the outer | `v4_an_inner_reduction_stopping_…` |
| `take`, `take-while`, `some`, `every?`, `nth` fuse and stop at the deciding element | `v4_early_terminating_consumers_fuse` |
| `(take 0 …)` touches nothing | `v4_taking_nothing_does_not_touch_the_source` |
| reducing a `take` of each infinite source terminates | `v4_reducing_a_take_of_an_infinite_source_terminates` |
| a fused `take` computes exactly what it yields | `v4_a_fused_take_computes_exactly_…` |

### V5: `for`, `doseq`, `run!` (§12; gate 13)

| requirement | test |
| --- | --- |
| one binding | `v5_for_with_one_binding_is_a_map` |
| `:when`, `:let`, `:while`, alone and combined | `v5_for_when_let_while`, `v5_gate_13_the_proposals_own_example` |
| several bindings; where a modifier sits decides what it ends | `v5_for_with_several_bindings_nests_rightmost_fastest` |
| lazy in every binding | `v5_for_is_lazy_in_every_binding` |
| the body runs at consumption, and again | `v5_for_runs_its_body_when_consumed_…` |
| it *is* the views: same record, same fusion | `v5_for_is_the_views_it_describes` |
| `doseq` grammar, order of effects, nil | `v5_doseq_has_the_full_binding_grammar`, `guard_v5_doseq_with_one_binding`, `v5_doseq_consumes_a_view_once_in_order` |
| `doseq` is nested reductions; allocates no sequence | `v5_doseq_compiles_to_nested_reductions`, `v5_doseq_allocates_no_sequence` |
| `run!` is one reduction | `v5_run_is_one_reduction_for_effect` |

### V6: the memoized cell (§7, §9, §11, §12; gates 14–20)

| requirement | test |
| --- | --- |
| the body runs once (gate 14), and only when asked | `v6_gate_14_…`, `v6_the_body_does_not_run_until_the_seq_is_asked` |
| a `LazySeq` under every consumer, `=`, `cons`, printing | `v6_a_lazy_seq_is_a_seq_like_any_other` |
| `realized?` per cell; false for views | `v6_realized_is_false_for_a_view_and_tracks_each_cell` |
| caches a view (gate 15) | `v6_gate_15_lazy_seq_caches_a_view` |
| element by element | `v6_a_cached_view_is_realized_one_element_at_a_time` |
| through `filter`+`map`, `concat`, `cons`, `for`, `take` | `v6_caching_reaches_through_every_kind_of_view` |
| `rest` is a `LazySeq` or a `List`: ten body shapes | `v6_rest_of_a_lazy_seq_is_a_lazy_seq_or_a_list` |
| `doall` forces and answers the cell; `dorun` | `v6_doall_forces_a_lazy_seq_to_its_end_and_answers_it` |
| body normalization: 22 bodies (gate 20) | `v6_gate_20_a_body_may_answer_any_seqable_or_nil` |
| a non-seqable body is an error naming its type | `v6_gate_20_a_body_that_is_not_seqable_…` |
| the ported and the unported Clojure body (§2) | `v6_the_ported_lazy_functions_work`, `v6_a_clojure_body_ported_without_the_empty_edit_…` |
| `lazy-cat` | `v6_lazy_cat_concatenates_without_evaluating_its_arguments` |
| `repeatedly`, `repeatedly-n` are memoized | `v6_repeatedly_is_memoized` |
| `fibs` and `nats` are linear (gate 16) | `v6_gate_16_fibs_is_linear`, `v6_gate_16_nats_is_linear` |
| §1's examples; a sieve of views inside cells | `v6_the_summary_examples_work`, `v6_the_sieve_runs_on_views_inside_cells` |
| forwarding fills every cell, runs each body once | `v6_nested_lazy_seqs_forward_to_the_innermost_…` |
| iterative forcing: a million forwards, a long rejected run, long walks | `v6_a_million_forwarding_cells_…`, `v6_a_lazy_filter_…`, `v6_walking_a_long_lazy_seq_…` |
| re-entrancy is a clean error (gate 19) | `v6_gate_19_…`, `v6_a_lazy_seq_that_forces_itself_through_its_own_global_…` |
| reading earlier cells of oneself is not re-entrancy | `v6_reading_earlier_cells_of_oneself_…` |
| poison: later forms report it; only that cell; realized prefix kept (gate 19) | three tests in `lazy_session.rs` |
| the thunk is released, with a retaining control (gate 17) | `lazy_seq_releases_its_thunk_once_realized`, `lazy_seq_holds_what_its_value_holds_…`, `a_pending_lazy_seq_that_is_dropped_…`, `every_cell_of_a_cached_view_releases_its_producer` (lib) |
| deep free (gate 18) | `v6_gate_18_…`, `v6_a_realized_cached_view_is_dropped_without_overflow` |
| `reduced` over an infinite lazy seq | `v6_reduce_over_an_infinite_lazy_seq_stops_at_reduced` |

## 4. Gates

| gate | covered by |
| --- | --- |
| 1 | `v1_range_with_no_argument_…`, `v1_iterate_…`, `v1_cycle_…`, `v1_repeat_…`, `v1_range_elements_are_ints_…` |
| 2 | `v1_a_range_reduces_and_counts_at_five_million`, `v1_reducing_a_range_takes_constant_memory` |
| 3 | `v1_first_match_in_a_billion_element_range_…`; with `filter`, in `v2_a_long_run_of_rejected_elements_…` |
| 4 | `v2_no_transformer_calls_anything_…`, `v2_first_of_a_view_computes_one_element` |
| 5 | `guard_v2_a_full_reduce_…`, `guard_v2_a_full_cursor_walk_…`, `v2_each_transformer_calls_its_function_once_…` |
| 6 | `v2_twice_is_twice` |
| 7 | `v2_a_long_run_of_rejected_elements_uses_constant_stack` |
| 8 | `v2_a_fused_pipeline_runs_in_constant_memory` |
| 9 | `v2_fusion_allocates_no_cursor`, and deterministically by the `PROBE` tests |
| 10 | `v2_gate_10_everything_is_a_seq` |
| 11 | `tests/lazy_diagnostics.rs` |
| 12 | `v4_gate_12_…`, `v4_early_terminating_consumers_fuse` |
| 13 | `tests/lazy_for.rs` |
| 14 | `v6_gate_14_…` |
| 15 | `v6_gate_15_…` |
| 16 | `v6_gate_16_fibs_is_linear` (with `map2`), `v6_gate_16_nats_is_linear` |
| 17 | the four `lazy_seq_…` refcount tests in the lib suite |
| 18 | `v6_gate_18_…`, `p1_a_two_million_element_list_…` |
| 19 | `v6_gate_19_…` (cell), `v6_gate_19_a_failed_realization_poisons_the_cell`, `v2_a_view_over_a_trapping_function_…` (session) |
| 20 | `v6_gate_20_…` (2) |
| 21 | `tests/lazy_perf.rs` and the `lazyseq` benchmarks (§7 below). Recorded, not asserted: the absolute times, and max RSS of a memoized walk whose head the caller holds |

## 5. Requirements the tests add

The gates are examples. These are properties the proposal's text implies or
needs but does not state as a gate. Each is one named test, so a decision the
other way is a one-test change.

| property | why | test |
| --- | --- | --- |
| **`take` never steps its source past the last element it yields** | §6 positions a filter cursor in `rest`. A take cursor that calls its source's `rest` after yielding element *n* makes `(take 1 (filter p (range)))` hang when no second match exists. Clojure's `take` does not. | `v2_take_never_steps_…`, `v2_take_computes_exactly_…`, `v4_a_fused_take_computes_exactly_…`, `v4_taking_nothing_…` |
| **A cursor walk of `filter` over `map` calls `f` once per element** | Gate 5 says so. §6's sketch does not do it: `filter-skip` computes `(pred (first s))` and `first` then recomputes `(first s)`, so `f` runs twice for every element that passes. The filter cursor has to keep the head it tested. | `guard_v2_a_full_cursor_walk_…`, `v2_first_of_a_view_computes_one_element` |
| **`(def name <lazy>)` does not traverse it** | Today `def` renders its value through `Show` (see §9). §1 and §6 define `fibs`, `nats` and `(def evens (filter even? (range)))` and say they return at once. | every test that `def`s a view or a cell; first to fail is `v2_no_transformer_calls_anything_…` |
| **`nth` walks any seq** | §12 says "the derived walk". Today `nth` on a record without an `Indexed` row is "no method". | `v2_nth_last_second_walk_a_view`, `v1_range_with_no_argument_…` |
| **An inner `reduced` does not end an outer reduction** | Fused layers share one loop; the marker must be consumed by the layer it was aimed at. | `v4_an_inner_reduction_stopping_…` |
| **Each `Reducible` row stops at `reduced`, not only the sources** | "every reduce loop checks for it" | `v4_every_reducible_loop_stops_at_reduced` |
| **`distinct`/`dedupe` state is per cursor, also for two live cursors** | §12 says per traversal; two cursors alive at once is the stronger case | `v2_distinct_and_dedupe_keep_their_state_in_the_cursor` |
| **Reading earlier cells of a self-referential seq is not re-entrancy** | the check sits beside the `fibs`/`nats` knot | `v6_reading_earlier_cells_of_oneself_…` |
| **Poison is per cell, and the realized prefix stays readable** | §9 speaks of "the cell" | `v6_only_the_cell_that_failed_is_poisoned`, `v6_a_cached_view_that_fails_part_way_…` |
| **Sequential `=` excludes strings, maps and sets** | "both are sequential" | `guard_p3_a_sequence_is_not_equal_to_a_non_sequential_value` |

## 6. Assumptions

**Open questions (§16)**, taken as the body of the proposal has them:

| question | assumed | tests that pin it |
| --- | --- | --- |
| 2. `iterate` | an uncached cursor | `v1_iterate_calls_its_function_only_to_step` |
| 3. `def`-of-a-view hint | on, level `hint` | `v3_def_of_a_view_hints_…`, `v3_each_diagnostic_has_the_level_…` |
| 4. `doall` on a view | answers a new `List` | `v2_doall_computes_once_and_answers_a_list` |
| 5. `reduced` | lands in V4; V2 tests do not need it | `tests/lazy_reduced.rs` |
| 7. multi-arity `defn` | not there: `map2`, `repeat-n`, `repeatedly-n` | wherever those names appear |
| 8. retry after a failed force | no: poisoned | `v6_gate_19_a_failed_realization_poisons_the_cell` |
| 1. REPL print limit | not tested | |
| 9. `vec` | not tested; the tests use `(into [] s)` | |

**Record names** (`Range`, `Naturals`, `Iterate`, `Repeat`, `Cycle`, `Mapped`,
`MappedSeq`, `Filtered`, `FilteredSeq`, `Taken`, `Concat`, `Cons`, `LazySeq`,
`Reduced`) are the proposal's. Two tests pin the source and view names
(`v1_sources_are_not_lists`, `v2_views_are_records_with_these_names`); `:Cons`,
`:LazySeq` and `:Mapped` also appear where a type *is* the requirement.

**Message words.** A diagnostic or error must contain these, case ignored:

| message | words |
| --- | --- |
| discarded view | the function's name, `lazy`, `not used`; and `doseq` or `run!` |
| traversed twice | `` `name` ``, `traversed twice`; and `doall`, `lazy-seq` |
| def of a view | `` `name` ``, `lazy view`, `recomputes`; and `doall` |
| `doall` as a statement | `doall`, `still a view` |
| view as a condition | `always`, `empty?` |
| cursor walk | `dispatch`, `layer`; and `reduce`, `doall` |
| capture arithmetic | `` `name` ``, `@Int` |
| stacked layers | `doall` |
| re-entrant or poisoned force | `lazy seq`, `being realized`; poisoned also `failed` |
| non-seqable body | the type's name (`Int`) |

## 7. Performance

Two mechanisms, for two kinds of regression.

**Ratios, asserted** (`tests/lazy_perf.rs`). Each test times two workloads in
one process and asserts their ratio, so machine speed cancels
(`docs/benchmarking.md`). The bounds are wide: they catch a lost fast path or
a change of complexity class.

| test | asserts | proposal's figure |
| --- | --- | --- |
| `perf_find_first_…` | find-first ≥ 50× faster than a full pass, vector and list | ~500× (§3.2) |
| `perf_take_of_a_long_pipeline_…` | `take 10` ≥ 50× faster than a full pass | ~300× (§3.4) |
| `perf_a_fused_reduce_beats_stepping_the_same_view` | fused ≤ 0.8× the cursor walk | 0.3–0.6× (§3.2) |
| `perf_a_fused_pipeline_costs_a_small_factor_…` | fused ≤ 15× a hand-written reduce | ~10× (§3.3) |
| `perf_a_range_is_created_and_counted_in_constant_time` | a billion-element range ≤ 5× a ten-element one | O(1) (§6) |
| `perf_a_fused_reduce_scales_linearly` | 10× the elements ≤ 20× the time | 1.35 µs/element at 2M (§3.2) |
| `perf_a_second_traversal_of_a_lazy_seq_does_not_recompute` | second ≤ ⅓ of first; a view's is not | §7 |
| `perf_a_memoized_cell_per_element_…` | cached pass ≤ 150× fused | 15–45× (§3.1) |
| `perf_a_self_referential_lazy_seq_is_linear_in_time` | 8× the index ≤ 28× the time | gate 16 |
| `guard_perf_stepping_a_view_costs_a_bounded_factor_per_layer` | one layer ≤ 12×, three ≤ 30× the bare walk | 2–5× (§3.3) |

**Constant factors, recorded** (`benchmarks/suite/lz*`, tag `lazyseq`; gate
21). Each program's result is checked against `expected` on every iteration.

| benchmark | workload | on `feat/atoms` (release, this laptop) | status |
| --- | --- | --- | --- |
| `lzfused` | `(reduce + 0 (filter even? (map inc xs)))`, 20 000 | 26 ms | runs |
| `lzwalk` | the same pipeline, stepped by hand | 26 ms | runs |
| `lzfind` | `(first (filter big? (map inc v)))`, match at 11 | 60 ms | runs |
| `lztake` | `(reduce + 0 (take 10 (filter even? (map inc v))))` | 52 ms | runs |
| `lzrange` | `(reduce + 0 (range 20000))` | 6.7 ms | runs |
| `lzcached` | `(reduce + 0 (lazy-seq (map inc xs)))` | | `broken:` until V6 |
| `lzfor` | `(reduce + 0 (for [x xs :when (even? x)] (* x x)))` | | `broken:` until V5 |

The five that run today are the *before*. Workflow:

```bash
cargo run -p tbench --release -- run --save --label before-lazy-seqs     # once, on a quiet machine
# … after each phase …
cargo run -p tbench --release -- run --save --label post-lazy-V2
cargo run -p tbench --release -- compare before-lazy-seqs post-lazy-V2
```

- Save with the whole suite, so `mapfilter`, `sum` and `respec` are in the
  same run: §14 says V2 will move them and that the move is recorded.
- Set `lzfor` and `lzcached` to `status = "ok"` when their phase lands.
- The timings above are single runs on a loaded machine, taken on
  `feat/atoms` before the rebase, and are not a baseline. No run has been
  saved; take the *before* on this base.

## 8. Not covered

- **V8, typed views.** `(first (map inc (list 1 2 3)))` infers `Any` until
  then; no test pins either answer.
- **The REPL's print limit** (open question 1) and the interactive REPL at all.
- **Rival implementations** of the `lz*` benchmarks.
- **Max RSS of a walk over a lazy seq** (gate 21). §11 predicts it is linear
  until owned parameters land, because the caller owns the argument for the
  whole call. A `loop` whose only reference is the loop variable is linear
  too on the prototype (about 170 bytes per element), so there is no
  head-free spelling to assert against today.
- **`seq?`, `sequential?`, `coll?`** on the new records. `seq?` is `list?`
  today, so it is false even for a vector's seq; the proposal does not say
  what it becomes.
- **Cycles** (§11): the leak at a redefined `fibs` is bounded and not observable
  from a program.
- **`shuffle`**: §12 names it; the prelude has none.
- **Threads**: one thread, as the proposal.

## 9. Found while writing these

About the tree as it was on `feat/atoms` (not re-checked on `feat/startup`;
confirm any you rely on):

1. **`(def name value)` renders `value`.** A `Show` row runs at every `def`.
   With views that print as their elements, a def'd view is traversed when it
   is defined and `(def nat (range))` does not return. Not in the proposal.
2. **`nth` has no fallback for seq records** ("no method 'core/nth' for
   (LazySeq, Int)"). §12 assumes one.
3. **`reduce` does not work under `--interpreter`** ("Undefined variable:
   reduce-internal"), so §12's "the prelude's sequence functions keep their
   present eager list definitions" is not quite the present.
4. **A function whose body always traps cannot be passed to `map`** ("Cannot
   compute_fn_signature returning abstract Bottom type"). The tests avoid it.
5. **`(flatten (list 1 (list 2 (list 3 [4])) 5))` segfaults** (a vector
   nested in the lists).
6. **A user `deftype` seq has the automatic `Counted` row** (its field
   count). "`Mapped` over a `Counted` source answers in O(1)" (§12) would
   answer 2 for a map over such a type. The rule needs a way to tell a real
   `Counted` row from the automatic one.
7. **Quasiquote expands through the name `concat`.** Shadowing `concat` with a
   view-returning function breaks every macro expanded afterwards. §12 has
   this ("the primop keeps a private name"); it is the first thing to do in V2.

About the proposal:

8. §6's `FilteredSeq` contradicts gate 5 (§5 above, second row).
9. §6's cursors position eagerly in `rest`; `take` needs the opposite (§5
   above, first row).
10. A user `Reducible` row written before V4 does not check `reduced`. After
    V4, `(take 5 (map f user-seq))` reduces through it and runs to the end of
    the source: forever, if it is infinite. `core.tlsp`'s protocol comment
    should state the contract.
11. §15's intro counts gates to 22; the list ends at 21.
12. §6 gives a view `Seq` rows that each take a fresh seq:
    `(first m)` is `(first (seq m))`, and so are `rest` and `empty?`. A loop
    that steps a *view* without calling `seq` first therefore positions a
    `Filtered` three times for its first element (measured on the prototype:
    104 calls of `f` and `pred` for 100 elements). Gate 5's "a full
    `first`/`rest` walk" holds only for a walk that starts from `(seq coll)`.
    Either the gate says so, or the view's rows should not exist and
    `first` on a view should go through `seq` once in the derived function.

## 10. Checked how

- All of `tests/lazy_*.rs` was run against `feat/atoms` (release build), and
  each failure was read to confirm it fails on the missing behaviour, not on
  a mistake in the test program. A few test programs were corrected after
  that reading.
- After the rebase onto `feat/startup` the whole suite was run again (release
  build): 32 pass (the 31 `guard_` tests and the one perf test named at the
  top), 168 fail, 1 lib test is ignored. On this base only the pass/fail
  split was checked, not each failure's reason.
- A throwaway userland prototype of §6–§8 (the records as plain `deftype`s)
  was run under `TANTALISP_TEST_PREAMBLE` to check that test programs are
  well-formed against something that should pass them. It is where findings
  1, 2 and 7 came from. Tests that need `concat`, `for`, `reduced`, the
  diagnostics, iterative free or sequential `=` could not be checked this way
  and have only been reasoned through.
- The five runnable benchmarks pass their `expected` gate in
  `tests/benchmark_results.rs` on `feat/startup`; they were not timed there.
