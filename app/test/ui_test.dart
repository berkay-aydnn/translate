import 'package:flutter_test/flutter_test.dart';
import 'package:translate_app/ui/widgets.dart';

void main() {
  test('compareTr Türk alfabesine göre sıralar', () {
    final names = ['Zulu', 'İngilizce', 'Çince', 'Almanca', 'Ibo', 'Ukraynaca', 'Şili', 'Cava'];
    names.sort(compareTr);
    expect(names, ['Almanca', 'Cava', 'Çince', 'Ibo', 'İngilizce', 'Şili', 'Ukraynaca', 'Zulu']);
  });

  test('relativeTime kısa Türkçe ifade üretir', () {
    final now = DateTime.now();
    expect(relativeTime(now), 'şimdi');
    expect(relativeTime(now.subtract(const Duration(minutes: 5))), '5 dk önce');
    expect(relativeTime(now.subtract(const Duration(hours: 3))), '3 sa önce');
    expect(relativeTime(null), '');
  });
}
