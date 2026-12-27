# Model sizes

`src/providers/model_sizes.json` is made from [models.dev](https://models.dev)
([source](https://github.com/anomalyco/models.dev), MIT, `LICENSE`). The current
file is from `https://models.dev/api.json` as downloaded on 2026-12-27, when the
repository was at `555eeade2c0b0339feda6cd2040c025ba4950fd8`.

To refresh it, run this, read the diff and update the date and commit above:

```sh
python3 third_party/models.dev/update.py
cargo test --locked --lib model_sizes
```

## Changes

- Only the OpenAI, Anthropic and OpenCode Go providers are kept, under Mote's
  connection names. OpenCode Go has only the models Mote can use.
- Models that cannot call tools are left out.
- Each model keeps `limit.context`, and the smallest prompt size at which its
  price goes up (`price_step`, from `cost.tiers`).

## ChatGPT

models.dev has no sizes for ChatGPT accounts. The table in
`src/providers/model_sizes.rs` repeats the numbers in
`packages/ai/catalog/providers/openai-codex.ts` of
[Pi](https://github.com/earendil-works/pi) at `295ba95`. Pi says they are what
ChatGPT's own model list returned in November and December 2026. Mote has not
checked them.
