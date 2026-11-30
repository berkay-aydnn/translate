import 'dart:async';

import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:translate_app/api/daemon_client.dart';
import 'package:translate_app/main.dart';
import 'package:translate_app/main_window/main_window.dart';
import 'package:translate_app/main_window/onboarding.dart';
import 'package:translate_app/popup/popup.dart';
import 'package:translate_app/ui/theme.dart';

LanguagePack _pack(String from, String to, [num? size = 10000000]) => (
  id: '$from-$to',
  from: from,
  to: to,
  version: '1',
  size: size,
  experimental: false,
  installed: false,
);

List<String> _ids(List<LanguagePack> packs) => [for (final p in packs) p.id];

class _FakeClient extends DaemonClient {
  _FakeClient() : super(0);
  final stream = StreamController<DaemonEvent>();
  List<LanguagePack> installed = [];
  List<LanguagePack> available = [_pack('tr', 'en'), _pack('en', 'tr')];
  final requested = <String>[];
  final failing = <String>{};
  final patches = <Json>[];
  Object? packsError, catalogFailure, translateError;
  Completer<void>? gate;

  @override
  Stream<DaemonEvent> events() => stream.stream;
  @override
  Future<DaemonConfig> config() async => _config({});
  @override
  Future<DaemonConfig> updateConfig(Json changes) async {
    patches.add(changes);
    return _config(changes);
  }

  DaemonConfig _config(Json changes) => DaemonConfig.fromJson({
    'targetLanguage': 'tr',
    'alternateLanguage': 'en',
    'engine': 'auto',
    'onlineProvider': 'google',
    'onlineTimeoutMs': 4000,
    'offlineIdleUnloadSeconds': 300,
    'historyLimit': 100,
    ...changes,
  });

  @override
  Future<DaemonStatus> status() async =>
      (version: '1', memoryMB: 1, online: true, models: <String>[]);
  @override
  Future<PackState> packs() async {
    if (packsError case final error?) throw error;
    return (installed: [...installed], installing: <PackProgress>[]);
  }

  @override
  Future<List<LanguagePack>> catalog({bool refresh = false}) async {
    if (catalogFailure case final error?) throw error;
    return available;
  }

  @override
  Future<void> installPack(LanguagePack pack) async {
    requested.add(pack.id);
    await gate?.future;
    if (failing.contains(pack.id)) {
      throw const DaemonException('download_failed', 'indirilemedi');
    }
    installed.add(pack);
  }

  @override
  Future<Translation> translate(
    String text, {
    String? from,
    String? to,
    String? engine,
    String? source,
  }) async => throw translateError!;
}

Future<void> _pump(
  WidgetTester tester,
  _FakeClient api, [
  Size size = const Size(900, 900),
]) async {
  tester.view.physicalSize = size;
  tester.view.devicePixelRatio = 1;
  addTearDown(tester.view.reset);
  addTearDown(api.stream.close);
  await tester.pumpWidget(
    MaterialApp(theme: AppTheme.light(), home: MainWindow(api: api)),
  );
  await tester.pump();
  await tester.pump();
}

Future<void> _tap(WidgetTester tester, String text) async {
  await tester.ensureVisible(find.text(text));
  await tester.pump();
  await tester.tap(find.text(text));
  await tester.pump();
  await tester.pump();
}

void main() {
  group('planPacks', () {
    test('Doğrudan paketler iki yön için seçilir', () {
      final plan = planPacks('tr', 'en', [_pack('tr', 'en'), _pack('en', 'tr')], []);
      expect(_ids(plan.download), ['tr-en', 'en-tr']);
      expect(plan.unavailable, isEmpty);
    });

    test('zh-Hans İngilizce üzerinden bulunur, zh ile karışmaz', () {
      final catalog = [
        for (final (f, t) in [('zh-Hans', 'en'), ('en', 'zh-Hans'), ('tr', 'en'), ('en', 'tr'), ('zh', 'en'), ('en', 'zh')])
          _pack(f, t),
      ];
      final plan = planPacks('zh-Hans', 'tr', catalog, []);
      expect(_ids(plan.download), ['zh-Hans-en', 'en-tr', 'tr-en', 'en-zh-Hans']);
      expect(plan.unavailable, isEmpty);
    });

    test('Kurulu paketler atlanır, kurulu pivot doğrudana yeğlenir', () {
      final catalog = [_pack('de', 'fr'), _pack('fr', 'en'), _pack('en', 'de')];
      final plan = planPacks('de', 'fr', catalog, [_pack('de', 'en'), _pack('en', 'fr')]);
      expect(_ids(plan.download), ['fr-en', 'en-de']);
    });

    test('Yolu olmayan yön bildirilir; aynı dilde paket istenmez', () {
      final plan = planPacks('tr', 'en', [_pack('en', 'tr')], []);
      expect(_ids(plan.download), ['en-tr']);
      expect(plan.unavailable, [(from: 'tr', to: 'en')]);
      expect(planPacks('tr', 'tr', [], []).download, isEmpty);
    });

    test('Toplam boyut eksik bilgiyi belirtir', () {
      expect(totalSizeText([_pack('a', 'b'), _pack('b', 'a')]), 'Toplam 20 MB');
      expect(totalSizeText([_pack('a', 'b'), _pack('b', 'a', null)]), 'Toplam en az 10 MB');
      expect(totalSizeText([_pack('a', 'b', null)]), 'Toplam boyut bilinmiyor');
    });
  });

  testWidgets('Paket yoksa kart görünür, indirince kaybolur', (tester) async {
    final api = _FakeClient()..gate = Completer<void>();
    await _pump(tester, api);
    expect(find.byType(WelcomeCard), findsOneWidget);
    expect(find.text('Toplam 20 MB'), findsOneWidget);

    await _tap(tester, 'İndir');
    api.stream.add((name: 'pack-progress', data: {'id': 'tr-en', 'received': 5, 'total': 10}));
    await tester.pump();
    await tester.pump();
    expect(find.text('%50'), findsOneWidget);

    api.gate!.complete();
    await tester.pumpAndSettle();
    expect(api.requested, ['tr-en', 'en-tr']);
    expect(api.patches, isEmpty);
    expect(find.byType(WelcomeCard), findsNothing);
  });

  testWidgets('Biri başarısızsa kalan indirilir, yalnız eksik yeniden denenir', (tester) async {
    final api = _FakeClient()..failing.add('tr-en');
    await _pump(tester, api);
    await _tap(tester, 'İndir');
    await tester.pumpAndSettle();
    expect(api.requested, ['tr-en', 'en-tr']);
    expect(find.byType(WelcomeCard), findsOneWidget);
    expect(find.textContaining('Başarısız: indirilemedi'), findsOneWidget);

    api.failing.clear();
    await _tap(tester, 'Yeniden dene');
    await tester.pumpAndSettle();
    expect(api.requested, ['tr-en', 'en-tr', 'tr-en']);
    expect(find.byType(WelcomeCard), findsNothing);
  });

  testWidgets('Dil değişince yalnız değişen ayar gönderilir', (tester) async {
    final api = _FakeClient()..available = [_pack('de', 'en'), _pack('en', 'de')];
    await _pump(tester, api);
    await tester.tap(find.descendant(of: find.byType(WelcomeCard), matching: find.text('Türkçe')));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Almanca').last);
    await tester.pumpAndSettle();
    await _tap(tester, 'İndir');
    await tester.pumpAndSettle();
    expect(api.patches, [
      {'targetLanguage': 'de'},
    ]);
    expect(api.requested, ['de-en', 'en-de']);
  });

  testWidgets('Kurulu paket varsa kart yok', (tester) async {
    await _pump(tester, _FakeClient()..installed = [_pack('de', 'en')]);
    expect(find.byType(WelcomeCard), findsNothing);
  });

  testWidgets('Paket durumu okunamazsa (eski daemon) kart yok, çökme yok', (tester) async {
    await _pump(tester, _FakeClient()..packsError = const DaemonException('not_found', 'Yok'));
    expect(find.byType(WelcomeCard), findsNothing);
    expect(tester.takeException(), isNull);
  });

  testWidgets('Şimdi değil kartı oturum boyunca gizler', (tester) async {
    final api = _FakeClient();
    await _pump(tester, api);
    await _tap(tester, 'Şimdi değil');
    expect(find.byType(WelcomeCard), findsNothing);
    api.stream.add((name: 'hello', data: {}));
    await tester.pumpAndSettle();
    expect(find.byType(WelcomeCard), findsNothing);
  });

  testWidgets('Ağ yokken açıklama ve yeniden deneme görünür', (tester) async {
    final api = _FakeClient()..catalogFailure = const DaemonException('catalog_failed', 'Katalog yok');
    await _pump(tester, api);
    expect(find.textContaining('İnternet bağlantınızı'), findsOneWidget);
    api.catalogFailure = null;
    await _tap(tester, 'Yeniden dene');
    expect(find.text('Toplam 20 MB'), findsOneWidget);
  });

  testWidgets('En küçük pencerede taşma yok', (tester) async {
    // en→tr katalogda yok: "paket yok" satırı da sığmalı.
    final api = _FakeClient()
      ..available = [_pack('tr', 'en')]
      ..failing.add('tr-en');
    await _pump(tester, api, const Size(620, 420));
    expect(tester.takeException(), isNull);
    await _tap(tester, 'İndir');
    await tester.pumpAndSettle();
    expect(find.textContaining('Başarısız', skipOffstage: false), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  for (final (code, action, tab) in [
    ('no_pack', 'Dil paketlerini aç', 'paketler'),
    ('unavailable', 'Dil paketlerini aç', 'paketler'),
    ('no_api_key', 'Ayarları aç', 'ayarlar'),
  ]) {
    testWidgets('Popup $code hatasında düğme gösterir', (tester) async {
      tester.view.physicalSize = const Size(330, 220);
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.reset);
      final opened = <String>[];
      await tester.pumpWidget(
        MaterialApp(
          theme: AppTheme.light(),
          home: Scaffold(
            body: PopupErrorBox(error: DaemonException(code, 'ham mesaj'), onRetry: null, onOpen: opened.add),
          ),
        ),
      );
      expect(find.text('ham mesaj'), findsNothing);
      await tester.tap(find.text(action));
      expect(opened, [tab]);
      expect(resolveTab(mainWindowArgs(1, tab)), tab == 'paketler' ? 2 : 4);
      expect(tester.takeException(), isNull);
    });
  }

  testWidgets('Popup diğer hatalarda ham mesajı korur', (tester) async {
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: PopupErrorBox(error: const DaemonException('no_selection', 'Seçim yok'), onRetry: null, onOpen: (_) {}),
        ),
      ),
    );
    expect(find.text('Seçim yok'), findsOneWidget);
    expect(find.byType(TextButton), findsNothing);
  });

  testWidgets('Ana pencerede no_api_key ayarlara götürür', (tester) async {
    final api = _FakeClient()
      ..installed = [_pack('en', 'tr')]
      ..translateError = const DaemonException('no_api_key', 'ham');
    await _pump(tester, api);
    await tester.enterText(find.byType(TextField), 'hello');
    await tester.pump();
    await tester.tap(find.widgetWithIcon(FilledButton, Icons.translate));
    await tester.pumpAndSettle();
    await _tap(tester, 'Ayarları aç');
    await tester.pumpAndSettle();
    expect(find.text('Ayarları aç'), findsNothing);
    expect(find.text('Kaydet'), findsOneWidget);
  });
}
