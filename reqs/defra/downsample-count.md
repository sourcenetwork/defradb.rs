# `defra.downsample.window_count`: A window counts all the samples it combines

- **Parents:** ["go.view"]
- **Scenarios:** ["downsample_windows::integer_window_sum_is_exact_after_an_out_of_range_prefix", "downsample::aggregate::tests::a_rollup_count_at_the_limit_still_weights_the_average", "downsample::aggregate::tests::a_rollup_count_outside_int_fails_before_the_average"]
- **Scope:** "Testo covers the count and average. Only the database fixture can feed a window synthetic rollup counts at the signed 64-bit limits without creating that many samples."

Each input contributes its count to the window. The average uses that total, not the number of input rows. If combining counts would exceed the signed 64-bit range, aggregation fails with `downsample window count overflowed i64 at <view>` instead of returning an incorrect count or average.
