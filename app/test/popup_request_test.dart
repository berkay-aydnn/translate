import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:translate_app/api/daemon_client.dart';
import 'package:translate_app/main.dart';

class _Api extends DaemonClient {
  _Api() : super(1);
  final calls = <String>[];

  @override
  Future<Translation> translate(String text, {String? from, String? to, String? engine, String? source}) {
    calls.add('$source:$text');
    return Future.error(const DaemonException('x', 'x'));
  }

  @override
  Future<String> ocrText(String image) async {
    calls.add('görüntü:$image');
    return 'Merhaba';
  }

  @override
  Future<Translation> translateSelection({String? to, String? engine}) {
    calls.add('seçim');
    return Future.error(const DaemonException('x', 'x'));
  }
}

void main() {
  Matcher error(String code) => throwsA(isA<DaemonException>().having((e) => e.code, 'code', code));

  test('panel görüntüyü okutur, metni gösterip çevirir, dosyayı siler', () async {
    final dir = Directory.systemTemp.createTempSync();
    addTearDown(() => dir.deleteSync(recursive: true));
    final file = File('${dir.path}/ocr.json');
    final api = _Api();
    final steps = <String>[];
    void progress(String status, String? text) => steps.add('$status $text');
    final request = popupRequest(api, ['--popup', '--ocr-file=${file.path}']);
    final pending = expectLater(request(progress), error('x'));
    await Future<void>.delayed(const Duration(milliseconds: 40));
    expect(api.calls, isEmpty); // bölge henüz seçilmedi
    file.writeAsStringSync('{"image":"translate-ocr-1"}');
    await pending;
    expect(file.existsSync(), isFalse);
    expect(steps, ['Metin okunuyor… null', 'Çevriliyor… Merhaba']);
    // Yeniden denemede görüntü tekrar okunmaz.
    await expectLater(request(progress), error('x'));
    expect(api.calls, ['görüntü:translate-ocr-1', 'ocr:Merhaba', 'ocr:Merhaba']);

    file.writeAsStringSync('{"error":{"code":"plugin_disabled","message":"kapalı"}}');
    await expectLater(popupRequest(api, ['--ocr-file=${file.path}'])(progress), error('plugin_disabled'));
    file.writeAsStringSync('bozuk');
    await expectLater(popupRequest(api, ['--ocr-file=${file.path}'])(progress), error('ocr_failed'));
    await expectLater(popupRequest(api, ['--popup'])(progress), error('x'));
    expect(api.calls.last, 'seçim');
  });
}
