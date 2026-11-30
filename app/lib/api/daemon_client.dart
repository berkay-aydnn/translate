import 'dart:async';
import 'dart:convert';
import 'dart:io';

typedef Json = Map<String, dynamic>;

class DaemonException implements Exception {
  const DaemonException(this.code, this.message);
  final String code;
  final String message;

  @override
  String toString() => message;
}

typedef DictionaryTerm = ({String word, List<String> synonyms});
typedef DictionaryGroup = ({String pos, List<DictionaryTerm> terms});

class Translation {
  Translation.fromJson(Json json)
    : text = json['text'] as String,
      translation = json['translation'] as String,
      from = json['from'] as String,
      to = json['to'] as String,
      engine = json['engine'] as String,
      fallbackReason = json['fallbackReason'] as String?,
      dictionary = [
        for (final group in _objects(json['dictionary']))
          (
            pos: group['pos'] as String,
            terms: [
              for (final term in _objects(group['terms']))
                (
                  word: term['word'] as String,
                  synonyms: List<String>.from(term['synonyms'] as List? ?? []),
                ),
            ],
          ),
      ];

  final String text, translation, from, to, engine;
  final String? fallbackReason;
  final List<DictionaryGroup> dictionary;
}

typedef HistoryItem = ({
  String id,
  String text,
  String translation,
  String from,
  String to,
  DateTime? time,
  String engine,
});
typedef LanguagePack = ({
  String id,
  String from,
  String to,
  String version,
  num? size,
  bool experimental,
  bool installed,
});
typedef PackProgress = ({String id, num received, num? total});
typedef PluginInfo = ({
  String name,
  String description,
  bool enabled,
  String languages,
});
typedef ShortcutItem = ({
  String id,
  String label,
  String keys,
  String defaultKeys,
});

/// `GET /v1/shortcuts` ve SSE `shortcuts` gövdesi.
typedef ShortcutState = ({
  bool supported,
  String desktop,
  String? reason,
  List<ShortcutItem> items,
});
typedef ShortcutCheck = ({
  bool ok,
  String normalized,
  ({String app, String action})? conflict,
  String? warning,
});

ShortcutState readShortcuts(Json json) => (
  supported: json['supported'] == true,
  desktop: json['desktop'] as String? ?? 'other',
  reason: json['reason'] as String?,
  items: [
    for (final item in _objects(json['items']))
      (
        id: item['id'] as String,
        label: item['label'] as String? ?? item['id'] as String,
        keys: item['keys'] as String? ?? '',
        defaultKeys: item['default'] as String? ?? '',
      ),
  ],
);

typedef OcrLanguages = ({
  List<String> installed,
  List<String> selected,
  bool tesseract,
});

typedef DaemonStatus = ({
  String version,
  num memoryMB,
  bool online,
  List<String> models,
});

Iterable<Json> _objects(Object? value) => (value as List? ?? []).cast<Json>();

List<HistoryItem> readHistory(Json json) => [
  for (final item in _objects(json['items']))
    (
      id: item['id'].toString(),
      text: item['text'] as String,
      translation: item['translation'] as String,
      from: item['from'] as String,
      to: item['to'] as String,
      time: DateTime.tryParse(item['time'] as String? ?? '')?.toLocal(),
      engine: item['engine'] as String? ?? 'online',
    ),
];

List<LanguagePack> _packs(Object? value) => [
  for (final item in _objects(value))
    (
      id: item['id'] as String,
      from: item['from'] as String,
      to: item['to'] as String,
      version: item['version'].toString(),
      size: item['size'] as num?,
      experimental: item['experimental'] == true,
      installed: item['installed'] == true,
    ),
];

PackProgress readProgress(Json value) => (
  id: value['id'] as String,
  received: value['received'] as num,
  total: value['total'] as num?,
);

typedef PackState = ({
  List<LanguagePack> installed,
  List<PackProgress> installing,
});

PackState readPacks(Json json) => (
  installed: _packs(json['installed']),
  installing: _objects(json['installing']).map(readProgress).toList(),
);

List<PluginInfo> readPlugins(Json json) => [
  for (final item in _objects(json['plugins']))
    (
      name: item['name'] as String,
      description: item['description'] as String? ?? '',
      enabled: item['enabled'] == true,
      languages: item['languages'] as String? ?? 'eng+tur',
    ),
];

class DaemonConfig {
  DaemonConfig.fromJson(Json json)
    : targetLanguage = json['targetLanguage'] as String,
      alternateLanguage = json['alternateLanguage'] as String,
      engine = json['engine'] as String,
      onlineProvider = json['onlineProvider'] as String,
      deeplApiKey = json['deeplApiKey'] as String? ?? '',
      googleApiKey = json['googleApiKey'] as String? ?? '',
      hasDeeplApiKey =
          json['hasDeeplApiKey'] as bool? ??
          (json['deeplApiKey'] as String? ?? '').isNotEmpty,
      hasGoogleApiKey = json['hasGoogleApiKey'] as bool?,
      onlineTimeoutMs = json['onlineTimeoutMs'] as int,
      offlineIdleUnloadSeconds = json['offlineIdleUnloadSeconds'] as int,
      historyLimit = json['historyLimit'] as int;

  final String targetLanguage,
      alternateLanguage,
      engine,
      onlineProvider,
      deeplApiKey,
      googleApiKey;
  final bool hasDeeplApiKey;

  /// `null`: eski daemon, Google Cloud anahtarını desteklemiyor.
  final bool? hasGoogleApiKey;
  final int onlineTimeoutMs, offlineIdleUnloadSeconds, historyLimit;

  Json get fields => {
    'targetLanguage': targetLanguage,
    'alternateLanguage': alternateLanguage,
    'engine': engine,
    'onlineProvider': onlineProvider,
    'deeplApiKey': deeplApiKey,
    'googleApiKey': googleApiKey,
    'onlineTimeoutMs': onlineTimeoutMs,
    'offlineIdleUnloadSeconds': offlineIdleUnloadSeconds,
    'historyLimit': historyLimit,
  };
}

typedef DaemonEvent = ({String name, Json data});

Stream<DaemonEvent> parseEvents(Stream<List<int>> bytes) async* {
  var name = 'message';
  final data = <String>[];
  await for (final line
      in bytes.transform(utf8.decoder).transform(const LineSplitter())) {
    if (line.isEmpty) {
      if (data.isNotEmpty) {
        final Object? value = jsonDecode(data.join('\n'));
        if (value is Json) yield (name: name, data: value);
      }
      name = 'message';
      data.clear();
      continue;
    }
    final separator = line.indexOf(':');
    final field = separator < 0 ? line : line.substring(0, separator);
    var value = separator < 0 ? '' : line.substring(separator + 1);
    if (value.startsWith(' ')) value = value.substring(1);
    if (field == 'event') name = value.isEmpty ? 'message' : value;
    if (field == 'data') data.add(value);
  }
}

class DaemonClient {
  DaemonClient(this.port);
  final int port;
  final _http = HttpClient()
    ..connectionTimeout = const Duration(seconds: 2)
    ..findProxy = (_) => 'DIRECT';

  Uri _uri(String path) => Uri.parse('http://127.0.0.1:$port/v1$path');

  Future<HttpClientRequest> _open(String method, String path) async {
    final request = await _http.openUrl(method, _uri(path));
    request.followRedirects = false;
    request.headers.set(HttpHeaders.hostHeader, '127.0.0.1:$port');
    return request;
  }

  Future<Json> _request(
    String method,
    String path, {
    Json? body,
    Duration timeout = const Duration(seconds: 30),
  }) async {
    HttpClientRequest? request;
    try {
      request = await _open(method, path);
      if (body != null) {
        request.headers.contentType = ContentType.json;
        request.add(utf8.encode(jsonEncode(body)));
      }
      final (status, responseText) = await (() async {
        final response = await request!.close();
        return (response.statusCode, await utf8.decoder.bind(response).join());
      })().timeout(timeout);
      final response = jsonDecode(responseText) as Json;
      if (status < 200 || status >= 300) {
        final error = response['error'] as Json?;
        throw DaemonException(
          error?['code'] as String? ??
              (status == 404 ? 'not_found' : 'http_error'),
          error?['message'] as String? ?? 'İstek başarısız oldu ($status).',
        );
      }
      return response;
    } on SocketException {
      throw const DaemonException('disconnected', 'Daemon çalışmıyor');
    } on HttpException {
      throw const DaemonException('disconnected', 'Daemon çalışmıyor');
    } on TimeoutException {
      request?.abort();
      throw const DaemonException('timeout', 'İstek zaman aşımına uğradı.');
    } on FormatException {
      throw const DaemonException(
        'invalid_response',
        'Daemon yanıtı okunamadı.',
      );
    }
  }

  Future<Json> health() => _request('GET', '/health');
  Future<String> selection() async =>
      (await _request('GET', '/selection'))['text'] as String;
  Future<void> shutdown() async => _request('POST', '/shutdown', body: {});
  Future<Translation> translate(
    String text, {
    String? from,
    String? to,
    String? engine,
    String? source,
  }) async => Translation.fromJson(
    await _request(
      'POST',
      '/translate',
      body: {'text': text, 'from': ?from, 'to': ?to, 'engine': ?engine, 'source': ?source},
    ),
  );
  Future<Translation> translateSelection({String? to, String? engine}) async =>
      Translation.fromJson(
        await _request(
          'POST',
          '/translate-selection',
          body: {'to': ?to, 'engine': ?engine},
        ),
      );
  /// `captureOnly` ile yakalanmış görüntüdeki metin.
  Future<String> ocrText(String image) async =>
      (await _request(
            'POST',
            '/ocr-translate',
            body: {'image': image, 'textOnly': true},
            timeout: const Duration(seconds: 130),
          ))['text']
          as String;
  Future<Translation> ocr({String? to, String? engine}) async =>
      Translation.fromJson(
        await _request(
          'POST',
          '/ocr-translate',
          body: {'to': ?to, 'engine': ?engine},
          timeout: const Duration(seconds: 130),
        ),
      );
  Future<void> copy(String text) async {
    final result = await _request('POST', '/clipboard', body: {'text': text});
    if (result['ok'] != true) {
      throw const DaemonException(
        'clipboard_failed',
        'Çeviri panoya kopyalanamadı.',
      );
    }
  }

  Future<List<HistoryItem>> history() async =>
      readHistory(await _request('GET', '/history'));
  Future<void> clearHistory() async => _request('DELETE', '/history');
  Future<PackState> packs() async => readPacks(await _request('GET', '/packs'));
  Future<List<LanguagePack>> catalog({bool refresh = false}) async => _packs(
    (await _request(
      'GET',
      '/packs/catalog${refresh ? '?refresh=1' : ''}',
    ))['packs'],
  );
  Future<void> installPack(LanguagePack pack) async => _request(
    'POST',
    '/packs',
    body: {'from': pack.from, 'to': pack.to},
    timeout: const Duration(hours: 2),
  );
  Future<void> removePack(String id) async =>
      _request('DELETE', '/packs/${Uri.encodeComponent(id)}');
  Future<List<PluginInfo>> plugins() async =>
      readPlugins(await _request('GET', '/plugins'));
  Future<List<PluginInfo>> updatePlugin(String name, Json changes) async =>
      readPlugins(
        await _request(
          'PATCH',
          '/plugins/${Uri.encodeComponent(name)}',
          body: changes,
        ),
      );
  Future<ShortcutState> shortcuts() async =>
      readShortcuts(await _request('GET', '/shortcuts'));
  Future<ShortcutCheck> checkShortcut(String id, String keys) async {
    final json = await _request(
      'POST',
      '/shortcuts/check',
      body: {'id': id, 'keys': keys},
    );
    final conflict = json['conflict'] as Json?;
    return (
      ok: json['ok'] == true,
      normalized: json['normalized'] as String? ?? keys,
      conflict: conflict == null
          ? null
          : (
              app: conflict['app'] as String? ?? 'Başka bir uygulama',
              action: conflict['action'] as String? ?? '',
            ),
      warning: json['warning'] as String?,
    );
  }

  Future<ShortcutState> setShortcut(
    String id,
    String keys, {
    bool force = false,
  }) async => readShortcuts(
    await _request(
      'PATCH',
      '/shortcuts/${Uri.encodeComponent(id)}',
      body: {'keys': keys, if (force) 'force': true},
    ),
  );
  Future<OcrLanguages> ocrLanguages() async {
    final json = await _request('GET', '/ocr/languages');
    return (
      installed: List<String>.from(json['installed'] as List? ?? []),
      selected: List<String>.from(json['selected'] as List? ?? []),
      tesseract: json['tesseract'] != false,
    );
  }

  Future<DaemonConfig> config() async =>
      DaemonConfig.fromJson(await _request('GET', '/config'));
  Future<DaemonConfig> updateConfig(Json changes) async =>
      DaemonConfig.fromJson(await _request('PATCH', '/config', body: changes));
  Future<DaemonStatus> status() async {
    final json = await _request('GET', '/status');
    return (
      version: json['version'] as String,
      memoryMB: json['memoryMB'] as num,
      online: json['online'] == true,
      models: List<String>.from(json['offlineModelsInMemory'] as List),
    );
  }

  Stream<DaemonEvent> events() async* {
    final request = await _open('GET', '/events');
    request.headers.set(HttpHeaders.acceptHeader, 'text/event-stream');
    final response = await request.close().timeout(
      const Duration(seconds: 5),
      onTimeout: () {
        request.abort();
        throw TimeoutException('Olay bağlantısı açılmadı.');
      },
    );
    if (response.statusCode != 200) {
      await response.drain<void>();
      throw const DaemonException(
        'events_failed',
        'Olay bağlantısı açılamadı.',
      );
    }
    yield* parseEvents(response.timeout(const Duration(seconds: 40)));
  }

  void close() => _http.close(force: true);
}

String errorText(Object error) => switch (error) {
  DaemonException(:final message) => message,
  _ => 'İşlem tamamlanamadı.',
};
