# Çeviri test kümesi

`corpus.jsonl`: her satır `{lang, cat, text, wasm}`. İlk 130 satır İngilizce, sonraki 130 satır aynı metinlerin
Türkçesidir (i. satır ile i+130. satır birbirinin referans çevirisidir). `wasm`, aynı metnin eski Bergamot WASM
motorundaki (en-tr 1.0 / tr-en 1.0) çıktısıdır. Metinler bu proje için yazılmıştır.
