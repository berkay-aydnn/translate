import 'dart:async';

import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:translate_app/api/daemon_client.dart';
import 'package:translate_app/main_window/main_window.dart';
import 'package:translate_app/ui/widgets.dart';
import 'package:translate_app/ocr_languages.dart';
import 'package:translate_app/ui/theme.dart';

class _FakeClient extends DaemonClient {
  _FakeClient() : super(0);
  final stream = StreamController<DaemonEvent>();
  String selected = 'eng+tur';
  List<String> installed = ['eng', 'tur', 'deu', 'osd', 'xyz'];
  bool tesseract = true;
  Object? languagesError;
  final saved = <Json>[];
  final copied = <String>[];
  int loads = 0;
  bool? dictionary;

  @override
  Stream<DaemonEvent> events() => stream.stream;
  @override
  Future<DaemonConfig> config() async => DaemonConfig.fromJson({
    'targetLanguage': 'tr',
    'alternateLanguage': 'en',
    'engine': 'auto',
    'onlineProvider': 'google',
    'onlineTimeoutMs': 4000,
    'offlineIdleUnloadSeconds': 300,
    'historyLimit': 100,
  });
  @override
  Future<DaemonStatus> status() async =>
      (version: '1', memoryMB: 1, online: true, models: <String>[]);
  @override
  Future<List<PluginInfo>> plugins() async => [
    if (dictionary case final enabled?)
      (name: 'dictionary', description: 'Sözlük', enabled: enabled, languages: 'eng+tur'),
    (name: 'ocr', description: 'OCR', enabled: true, languages: selected),
  ];
  @override
  Future<List<PluginInfo>> updatePlugin(String name, Json changes) async {
    saved.add(changes);
    if (name == 'dictionary') dictionary = changes['enabled'] as bool;
    selected = changes['languages'] as String? ?? selected;
    return plugins();
  }

  @override
  Future<OcrLanguages> ocrLanguages() async {
    loads++;
    if (languagesError case final error?) throw error;
    return (installed: installed, selected: selected.split('+'), tesseract: tesseract);
  }

  @override
  Future<ShortcutState> shortcuts() async => (
    supported: true,
    desktop: 'kde',
    reason: null,
    items: [(id: 'ocr', label: 'Ekrandan çevir', keys: 'Alt+Shift+Q', defaultKeys: 'Alt+Shift+Q')],
  );
  @override
  Future<void> copy(String text) async => copied.add(text);
}

Future<void> _pump(WidgetTester tester, _FakeClient api, [Size size = const Size(900, 900)]) async {
  tester.view.physicalSize = size;
  tester.view.devicePixelRatio = 1;
  addTearDown(tester.view.reset);
  addTearDown(api.stream.close);
  await tester.pumpWidget(MaterialApp(theme: AppTheme.light(), home: MainWindow(api: api, initialTab: 3)));
  await tester.pumpAndSettle();
}

Finder _chip(String code) => find.byKey(ValueKey('ocr-$code'));

Future<void> _tap(WidgetTester tester, Finder finder) async {
  await tester.ensureVisible(finder);
  await tester.pumpAndSettle();
  await tester.tap(finder);
  await tester.pumpAndSettle();
}

void main() {
  test('Kurulum komutları dağıtıma göre; geçersiz kod komuta girmez', () {
    final commands = ocrInstallCommands(['chi_sim', 'deu', 'x; rm -rf /'], tesseract: true);
    expect(commands.fedora, 'sudo dnf install tesseract tesseract-langpack-chi_sim tesseract-langpack-deu');
    expect(commands.debian, 'sudo apt install tesseract-ocr tesseract-ocr-chi-sim tesseract-ocr-deu');
  });

  testWidgets('Diller adlarıyla seçilir; sıra korunur, son dil kaldırılamaz', (tester) async {
    final api = _FakeClient()..selected = 'tur+eng';
    await _pump(tester, api);
    for (final name in ['Türkçe', 'İngilizce', 'Almanca', 'xyz']) {
      expect(find.widgetWithText(FilterChip, name), findsOneWidget);
    }
    expect(_chip('osd'), findsNothing);
    expect(find.text('Fedora'), findsNothing);
    await _tap(tester, _chip('deu'));
    expect(api.saved.last, {'languages': 'tur+eng+deu'});
    await _tap(tester, _chip('tur'));
    await _tap(tester, _chip('eng'));
    expect(api.saved.last, {'languages': 'deu'});
    expect(tester.widget<FilterChip>(_chip('deu')).onSelected, isNull);
  });

  testWidgets('Kurulu olmayan seçili dil uyarılır, komut kopyalanır, kaldırılır', (tester) async {
    final api = _FakeClient()..selected = 'eng+fra';
    await _pump(tester, api);
    expect(find.textContaining('Kurulu olmayan seçili dil: Fransızca'), findsOneWidget);
    expect(find.text('sudo dnf install tesseract-langpack-fra'), findsOneWidget);
    await _tap(tester, find.byTooltip('Debian / Ubuntu komutunu kopyala'));
    expect(api.copied, ['sudo apt install tesseract-ocr-fra']);
    await _tap(tester, _chip('fra'));
    expect(api.saved.last, {'languages': 'eng'});
    expect(_chip('fra'), findsNothing);
    expect(find.text('Fedora'), findsNothing);
  });

  testWidgets('Tesseract yoksa kurulum komutu; Yenile listeyi yeniden alır', (tester) async {
    final api = _FakeClient()
      ..tesseract = false
      ..installed = [];
    await _pump(tester, api);
    expect(find.textContaining('Tesseract kurulu değil'), findsOneWidget);
    expect(find.text('sudo dnf install tesseract tesseract-langpack-eng tesseract-langpack-tur'), findsOneWidget);
    api
      ..tesseract = true
      ..installed = ['eng', 'tur'];
    final before = api.loads;
    await _tap(tester, find.byTooltip('Dil listesini yenile'));
    expect(api.loads, before + 1);
    expect(find.textContaining('Tesseract kurulu değil'), findsNothing);
  });

  testWidgets('Eski daemon 404: metin kutusuna dönülür', (tester) async {
    final api = _FakeClient()..languagesError = const DaemonException('not_found', 'Yok');
    await _pump(tester, api);
    expect(find.byType(FilterChip), findsNothing);
    await tester.enterText(find.byType(TextField), 'eng+deu');
    await _tap(tester, find.text('Kaydet'));
    expect(api.saved.last, {'languages': 'eng+deu'});
  });

  testWidgets('OCR kısayolu görünür; Değiştir Kısayollar kartına götürür', (tester) async {
    await _pump(tester, _FakeClient(), const Size(900, 520));
    expect(find.text('Kısayol: Alt+Shift+Q'), findsOneWidget);
    await _tap(tester, find.text('Değiştir'));
    expect(find.byKey(const ValueKey('capture-ocr')).hitTestable(), findsOneWidget);
  });

  testWidgets('Sözlük eklentisi açılabilir', (tester) async {
    final api = _FakeClient()..dictionary = false;
    await _pump(tester, api);
    expect(find.text('Yakında'), findsNothing);
    await _tap(tester, find.byType(Switch).first);
    expect(api.saved.last, {'enabled': true});
  });

  testWidgets('Sözlük karşılığına tıklanınca kopyalanır', (tester) async {
    final copied = <String>[];
    await tester.pumpWidget(MaterialApp(
      home: Scaffold(
        body: DictionaryView(
          groups: const [(pos: 'noun', terms: [(word: 'kitap', synonyms: <String>[])])],
          onCopy: copied.add,
        ),
      ),
    ));
    expect(find.text('İSİM'), findsOneWidget);
    await tester.tap(find.textContaining('kitap'));
    expect(copied, ['kitap']);
  });

  testWidgets('En küçük pencerede taşma yok', (tester) async {
    final api = _FakeClient()
      ..tesseract = false
      ..selected = 'chi_sim+chi_tra+aze_cyrl';
    await _pump(tester, api, const Size(620, 420));
    expect(tester.takeException(), isNull);
  });
}
