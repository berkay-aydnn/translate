import 'dart:convert';
import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:translate_app/api/daemon_client.dart';

void main() {
  late HttpServer server;
  late DaemonClient client;

  setUp(() async {
    server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
    client = DaemonClient(server.port);
  });

  tearDown(() async {
    client.close();
    await server.close(force: true);
  });

  test('Çeviri isteği yerel Host ile ve Origin olmadan gönderilir', () async {
    server.listen((request) async {
      expect(request.method, 'POST');
      expect(request.uri.path, '/v1/translate');
      expect(request.headers.value('host'), '127.0.0.1:${server.port}');
      expect(request.headers.value('origin'), isNull);
      expect(request.headers.contentType?.mimeType, 'application/json');
      expect(jsonDecode(await utf8.decoder.bind(request).join()), {
        'text': 'bank',
        'to': 'tr',
      });
      request.response.write(
        jsonEncode({
          'text': 'bank',
          'translation': 'banka',
          'from': 'en',
          'to': 'tr',
          'engine': 'online',
          'dictionary': [
            {
              'pos': 'noun',
              'terms': [
                {
                  'word': 'banka',
                  'synonyms': ['finans kuruluşu'],
                },
              ],
            },
          ],
        }),
      );
      await request.response.close();
    });
    final result = await client.translate('bank', to: 'tr');
    expect(result.translation, 'banka');
    expect(result.dictionary.single.terms.single.synonyms, ['finans kuruluşu']);
  });

  test('Daemon hata kodu ve Türkçe mesaj korunur', () async {
    server.listen((request) async {
      expect(request.uri.path, '/v1/translate-selection');
      request.response.statusCode = 400;
      request.response.write(
        jsonEncode({
          'error': {
            'code': 'no_selection',
            'message': 'Seçili metin bulunamadı.',
          },
        }),
      );
      await request.response.close();
    });
    await expectLater(
      client.translateSelection(),
      throwsA(
        isA<DaemonException>()
            .having((error) => error.code, 'kod', 'no_selection')
            .having(
              (error) => error.message,
              'mesaj',
              'Seçili metin bulunamadı.',
            ),
      ),
    );
  });

  test('Bağlantı reddedilince daemon hatası bildirilir', () async {
    await server.close();
    await expectLater(
      client.history(),
      throwsA(
        isA<DaemonException>().having(
          (error) => error.message,
          'mesaj',
          'Daemon çalışmıyor',
        ),
      ),
    );
  });

  test('Başarısız pano yazımı başarı olarak bildirilmez', () async {
    server.listen((request) async {
      expect(request.uri.path, '/v1/clipboard');
      request.response.write('{"ok":false}');
      await request.response.close();
    });
    await expectLater(
      client.copy('çeviri'),
      throwsA(
        isA<DaemonException>().having(
          (error) => error.code,
          'kod',
          'clipboard_failed',
        ),
      ),
    );
  });

  test('SSE aboneliği HTTP yanıtından olayları okur', () async {
    server.listen((request) async {
      expect(request.uri.path, '/v1/events');
      expect(request.headers.value('accept'), 'text/event-stream');
      request.response.headers.contentType = ContentType(
        'text',
        'event-stream',
        charset: 'utf-8',
      );
      request.response.write('event: hello\ndata: {"api":1}\n\n');
      await request.response.close();
    });
    final event = (await client.events().toList()).single;
    expect(event.name, 'hello');
    expect(event.data, {'api': 1});
  });

  test(
    'SSE parçalı UTF-8, CRLF, yorum ve çok satırlı veriyi ayrıştırır',
    () async {
      final bytes = utf8.encode(
        ': ping\r\n\r\n'
        'event: translation\r\n'
        'data: {"translation":\r\n'
        'data: "çeviri"}\r\n\r\n'
        'event: boş\n\n'
        'data: {"items":[]}\n\n'
        'event: tamamlanmamış\ndata: {"api":1}\n',
      );
      final events = await parseEvents(
        Stream.fromIterable(bytes.map((byte) => [byte])),
      ).toList();
      expect(events.map((event) => event.name), ['translation', 'message']);
      expect(events.map((event) => event.data), [
        {'translation': 'çeviri'},
        {'items': []},
      ]);
    },
  );
}
