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
  Future<Translation> translateSelection({String? to, String? engine}) {
    calls.add('seçim');
    return Future.error(const DaemonException('x', 'x'));
  }
}

void main() {
  Matcher error(String code) => throwsA(isA<DaemonException>().having((e) => e.code, 'code', code));

  test('panel ekrandan okunan metni çevirir, dosyayı siler', () async {
    final dir = Directory.systemTemp.createTempSync();
    addTearDown(() => dir.deleteSync(recursive: true));
    final file = File('${dir.path}/ocr.json')..writeAsStringSync('{"text":"Merhaba"}');
    final api = _Api();
    final request = popupRequest(api, ['--popup', '--ocr-file=${file.path}']);
    expect(file.existsSync(), isFalse);
    await expectLater(request(), error('x'));
    await expectLater(request(), error('x'));
    expect(api.calls, ['ocr:Merhaba', 'ocr:Merhaba']);

    file.writeAsStringSync('{"error":{"code":"plugin_disabled","message":"kapalı"}}');
    await expectLater(popupRequest(api, ['--ocr-file=${file.path}'])(), error('plugin_disabled'));
    await expectLater(popupRequest(api, ['--ocr-file=${file.path}'])(), error('ocr_failed'));
    await expectLater(popupRequest(api, ['--popup'])(), error('x'));
    expect(api.calls.last, 'seçim');
  });
}
