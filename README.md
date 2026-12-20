# nanoflush

`nanoflush` uses [nanocode](https://github.com/nanocodexyz/nanocode) to improve a file that has a numerical score.
An agent changes the file in a clean copy of your repository.
Your test command measures the score.
The agent starts the next session with the best file.

This fork of [NanoClimb 0.4.0](https://github.com/paradigmxyz/nanoclimb/tree/bd6ecb1) adds two optional search methods.
The default search uses the NanoClimb rules.

## Preliminary results

In trials with three sessions, **nanoflush RC1 reduced the median cycle count by 58%** compared with NanoClimb.
The median was 13,348 simulated clock cycles for RC1 and 31,805 for NanoClimb.

![VLIW cycle counts and estimated model costs for NanoClimb, nanoflush RC0 and nanoflush RC1. Lower cycle counts are better.](experiments/results/guarded/comparison.png)

**The most interesting finding is consistency.**
In these trials, the slowest RC1 program took 13,901 cycles.
The fastest NanoClimb program took 19,062 cycles.
The median cost estimate at API rates was 2.10 US cents for RC1 and 1.89 US cents for NanoClimb.

We tested each configuration three times on one Very Long Instruction Word (VLIW) task.
All three builds used the same advisory critic.

[Results and data on Hugging Face](https://huggingface.co/datasets/ethduke/nanoflush-vliw) · [Test procedure and limits](experiments/results/guarded/README.md)

## Installation

1. Install Rust 1.97 or later.
2. Install [nanocode](https://github.com/nanocodexyz/nanocode).
3. From the root of this repository, install `nanoflush`.

   ```sh
   cargo install --path .
   ```

## Example

Use the root of this repository as the working directory.
The [example](examples/toy-schedule) requires Python 3.
The first two steps do not use a model.

1. Make a plan to decrease the cycle count.

   ```sh
   nanoflush init --cd examples/toy-schedule \
     --keep schedule.py --eval "python3 eval.py" --min --unit cycles \
     "Minimize the cycle count for n=64 in schedule.py"
   ```

2. Check the initial score. The expected result is 448 cycles.

   ```sh
   nanoflush eval --cd examples/toy-schedule
   ```

3. Start the search. This step uses your model account.

   ```sh
   nanoflush run --cd examples/toy-schedule --legs 3 --budget-usd 10 \
     --method fork-and-flush,swarm-evolve --kit "$PWD/experiments/kits/toy-schedule" \
     --no-apply
   ```

4. Check the result.

   ```sh
   nanoflush status --cd examples/toy-schedule
   ```

The best file is in `examples/toy-schedule/.nanoflush/best/`.
The option `--no-apply` keeps the original file in your workspace.
The runner estimates model cost after each call.
The total cost can exceed the budget.

## Search methods

| Option | Function |
| --- | --- |
| `--method fork-and-flush` | Gives each session the notes from `--kit DIR`. Sets a limit of eight evaluations per session. Omits the target score. |
| `--method swarm-evolve` | Saves each candidate. Every third session can combine two candidates. A critic checks each proposed improvement. |

By default, both methods compare each candidate with the best file four times.
The mean score must improve by at least 1%.
An objection from the critic stops a replacement only if the evaluator confirms the failure twice.
The best file must pass the test between these two failures.

Use `nanoflush --help` for all options.
See the [experiment instructions](experiments/README.md) to compare builds.

## Tests

```sh
cargo test --all-targets
```

The tests use a mock agent.

## License

[MIT](LICENSE-MIT) or [Apache 2.0](LICENSE-APACHE).
