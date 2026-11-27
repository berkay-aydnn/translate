# Vendored: bergamot-translator (WASM)

Bu klasördeki dosyalar [`@browsermt/bergamot-translator@0.4.9`](https://www.npmjs.com/package/@browsermt/bergamot-translator)
paketinin `worker/` klasöründen değiştirilmeden alınmıştır.

- `translator-worker.cjs`: Orijinal adı `translator-worker.js`. Paket `"type": "module"` olduğu için
  Node.js'te CommonJS olarak yüklenebilmesi amacıyla uzantısı `.cjs` yapıldı. İçeriği aynıdır.
- `bergamot-translator-worker.js` / `.wasm`: Emscripten ile derlenmiş Marian/Bergamot çeviri motoru.

Lisans: **MPL-2.0**. Kaynak: <https://github.com/browsermt/bergamot-translator>
