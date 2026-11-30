import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:translate_app/api/daemon_client.dart';
import 'package:translate_app/main_window/settings.dart';

const _missing = 'Anahtar girilmedi: çeviriler çevrimdışı yapılır';
const _required = 'Anahtar girilmedi: çevrimiçi motor için anahtar gerekli';

Json _json([Json extra = const {}]) => {
  'targetLanguage': 'tr',
  'alternateLanguage': 'en',
  'engine': 'auto',
  'onlineProvider': 'google',
  'deeplApiKey': '',
  'onlineTimeoutMs': 4000,
  'offlineIdleUnloadSeconds': 300,
  'historyLimit': 100,
  ...extra,
};

Json _new([Json extra = const {}]) => _json({
  'googleApiKey': '',
  'hasGoogleApiKey': false,
  'hasDeeplApiKey': false,
  ...extra,
});

class _FakeClient extends DaemonClient {
  _FakeClient() : super(0);
  final patches = <Json>[];

  final copied = <String>[];
  final opened = <String>[];

  @override
  Future<void> copy(String text) async => copied.add(text);

  @override
  Future<DaemonConfig> updateConfig(Json changes) async {
    patches.add(changes);
    return DaemonConfig.fromJson(_new());
  }
}

Future<_FakeClient> _pump(
  WidgetTester tester,
  Json json, [
  Size size = const Size(1000, 1400),
  bool open = true,
]) async {
  tester.view.physicalSize = size;
  tester.view.devicePixelRatio = 1;
  addTearDown(tester.view.reset);
  final api = _FakeClient();
  addTearDown(api.close);
  await tester.pumpWidget(
    MaterialApp(
      home: Scaffold(
        body: SettingsPage(
          api: api,
          config: DaemonConfig.fromJson(json),
          status: null,
          onSaved: () {},
          openUrl: (url) async => api.opened.add(url),
        ),
      ),
    ),
  );
  final tile = find.byKey(const ValueKey('advanced'));
  if (open && !tester.widget<ExpansionTile>(tile).initiallyExpanded) {
    await tester.ensureVisible(find.text('Gelişmiş (isteğe bağlı)'));
    await tester.tap(find.text('Gelişmiş (isteğe bağlı)'));
    await tester.pumpAndSettle();
  }
  return api;
}

Finder _field(String key) => find.byKey(ValueKey(key));

Future<void> _save(WidgetTester tester) async {
  await tester.tap(find.text('Kaydet'));
  await tester.pumpAndSettle();
}

void main() {
  test('Yeni ve eski daemon ayarları okunur', () {
    final old = DaemonConfig.fromJson(_json({'deeplApiKey': '••••abcd'}));
    expect(old.googleApiKey, '');
    expect(old.hasGoogleApiKey, isNull);
    expect(old.hasDeeplApiKey, isTrue);
    final config = DaemonConfig.fromJson(
      _new({'googleApiKey': '••••wxyz', 'hasGoogleApiKey': true}),
    );
    expect(config.googleApiKey, '••••wxyz');
    expect(config.hasGoogleApiKey, isTrue);
    expect(config.hasDeeplApiKey, isFalse);
  });

  testWidgets('Seçili sağlayıcının anahtar alanı ve bilgisi görünür', (
    tester,
  ) async {
    await _pump(
      tester,
      _new({'deeplApiKey': '••••abcd', 'hasDeeplApiKey': true}),
    );
    expect(_field('googleApiKey'), findsOneWidget);
    expect(_field('deeplApiKey'), findsNothing);
    expect(find.text(_missing), findsOneWidget);

    await tester.enterText(_field('googleApiKey'), 'AIza-yeni');
    await tester.pump();
    expect(find.text(_missing), findsNothing);

    await tester.tap(find.text('DeepL'));
    await tester.pump();
    expect(_field('googleApiKey'), findsNothing);
    expect(_field('deeplApiKey'), findsOneWidget);
    expect(find.text(_missing), findsNothing);
  });

  testWidgets('Nasıl alınır yardımı sağlayıcıya göre; bağlantı açılır ve kopyalanır', (tester) async {
    final api = await _pump(tester, _new());
    expect(find.textContaining('faturalandırma'), findsNothing);
    await tester.tap(find.text('Nasıl alınır?'));
    await tester.pumpAndSettle();
    expect(find.textContaining('faturalandırma hesabı'), findsOneWidget);
    expect(find.textContaining('ücret işleyebilir'), findsOneWidget);
    await tester.tap(find.text('Bağlantıyı aç'));
    await tester.tap(find.text('Bağlantıyı kopyala'));
    await tester.pumpAndSettle();
    expect(api.opened, ['https://cloud.google.com/translate/docs/setup']);
    expect(api.copied, api.opened);

    await tester.tap(find.text('DeepL'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Nasıl alınır?'));
    await tester.pumpAndSettle();
    expect(find.text('https://www.deepl.com/pro-api'), findsOneWidget);
    expect(find.textContaining('ücret işleyebilir'), findsNothing);
    expect(find.textContaining('500'), findsNothing);
  });

  testWidgets('Anahtar bilgisi motor moduna göre değişir', (tester) async {
    await _pump(tester, _new({'engine': 'online'}));
    expect(find.text(_required), findsOneWidget);
    expect(find.text(_missing), findsNothing);

    await tester.tap(find.text('Otomatik'));
    await tester.pump();
    expect(find.text(_missing), findsOneWidget);
    expect(find.text(_required), findsNothing);

    await tester.tap(find.text('Çevrimiçi'));
    await tester.pump();
    expect(find.text(_required), findsOneWidget);
  });

  testWidgets('Yalnız girilen anahtar gönderilir', (tester) async {
    final api = await _pump(
      tester,
      _new({'deeplApiKey': '••••abcd', 'hasDeeplApiKey': true}),
    );
    await tester.enterText(_field('googleApiKey'), 'AIza-yeni');
    await tester.pump();
    await _save(tester);
    expect(api.patches, [
      {'googleApiKey': 'AIza-yeni'},
    ]);
  });

  testWidgets('Maskeli değer geri gönderilmez', (tester) async {
    final api = await _pump(
      tester,
      _new({'googleApiKey': '••••wxyz', 'hasGoogleApiKey': true}),
    );
    expect(find.text(_missing), findsNothing);
    await tester.enterText(_field('googleApiKey'), '••••wxyz');
    await tester.pump();
    await _save(tester);
    expect(api.patches, isEmpty);

    await tester.enterText(_field('googleApiKey'), '••••wxyzEK');
    await tester.pump();
    await _save(tester);
    expect(find.text('Alanı temizleyip anahtarı girin'), findsOneWidget);
    expect(api.patches, isEmpty);
  });

  testWidgets('Eski daemon ile sayfa çökmez, Google alanı gizlenir', (
    tester,
  ) async {
    final api = await _pump(tester, _json());
    expect(tester.takeException(), isNull);
    expect(_field('googleApiKey'), findsNothing);
    expect(find.textContaining('daemon eski'), findsOneWidget);

    await tester.tap(find.text('DeepL'));
    await tester.pump();
    expect(find.text(_missing), findsOneWidget);
    await _save(tester);
    expect(api.patches, [
      {'onlineProvider': 'deepl'},
    ]);
  });

  testWidgets('En küçük pencere genişliğinde açık yardımla taşma yok', (tester) async {
    // 620 px pencere - kenar çubuğu ve boşluklar.
    await _pump(tester, _new(), const Size(350, 420));
    await tester.ensureVisible(find.text('Nasıl alınır?'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Nasıl alınır?'));
    await tester.pumpAndSettle();
    expect(tester.takeException(), isNull);
  });

  testWidgets('Gelişmiş bölümü anahtarsız kapalı, anahtar varsa açık başlar', (tester) async {
    await _pump(tester, _new(), const Size(1000, 1400), false);
    expect(find.textContaining('ücretsiz, sınırsız'), findsOneWidget);
    expect(_field('googleApiKey'), findsNothing);

    await tester.pumpWidget(const SizedBox());
    await _pump(tester, _new({'googleApiKey': '••••wxyz', 'hasGoogleApiKey': true}), const Size(1000, 1400), false);
    expect(_field('googleApiKey'), findsOneWidget);
  });
}
