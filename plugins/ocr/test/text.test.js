import assert from 'node:assert/strict';
import { test } from 'node:test';
import { cleanText } from '../src/text.js';

test('satır sonunda bölünmüş sözcükleri birleştirir', () => {
  assert.equal(cleanText('çevi- \r\n  ri ve görün\u00ad\ntü'), 'çeviri ve görüntü');
});

test('fazla boşluğu temizler ve sözcük içindeki tireyi korur', () => {
  assert.equal(cleanText('  İngilizce-Türkçe\tçeviri\n  örneği \f'), 'İngilizce-Türkçe çeviri örneği');
  assert.equal(cleanText('başlık-\n\nyeni paragraf'), 'başlık-\n\nyeni paragraf');
  assert.equal(cleanText(' \n\t '), '');
});

test('paragrafları korur, paragraf içindeki satırları birleştirir', () => {
  assert.equal(cleanText('Birinci satır\nikinci satır\n\n\nYeni  paragraf\n'), 'Birinci satır ikinci satır\n\nYeni paragraf');
});
