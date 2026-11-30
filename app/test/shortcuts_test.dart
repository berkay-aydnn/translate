
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:translate_app/api/daemon_client.dart';
import 'package:translate_app/main_window/shortcut_keys.dart';
import 'package:translate_app/main_window/shortcuts_card.dart';
import 'package:translate_app/ui/theme.dart';

Json _body([String popup = 'Alt+Q']) => {
  'supported': true,
  'desktop': 'kde',
  'reason': null,
  'items': [
    {'id': 'popup', 'label': 'Seçimi çevir', 'keys': popup, 'default': 'Alt+Q'},
    {'id': 'ocr', 'label': 'Ekrandan çevir', 'keys': '', 'default': 'Alt+Shift+Q'},
  ],
};

class _FakeClient extends DaemonClient {
  _FakeClient() : super(0);
  final checks = <(String, String)>[];
  final patches = <(String, String, bool)>[];
  ({String app, String action})? conflict;
  String? warning;
  Object? patchError;

  @override
  Future<ShortcutCheck> checkShortcut(String id, String keys) async {
    checks.add((id, keys));
    return (ok: conflict == null, normalized: keys, conflict: conflict, warning: warning);
  }

  @override
  Future<ShortcutState> setShortcut(String id, String keys, {bool force = false}) async {
    patches.add((id, keys, force));
    if (patchError case final error?) throw error;
    return readShortcuts(_body(keys));
  }
}

Future<_FakeClient> _pump(
  WidgetTester tester, {
  Json? body,
  Size size = const Size(700, 900),
}) async {
  tester.view.physicalSize = size;
  tester.view.devicePixelRatio = 1;
  addTearDown(tester.view.reset);
  final api = _FakeClient();
  addTearDown(api.close);
  var state = readShortcuts(body ?? _body());
  await tester.pumpWidget(
    MaterialApp(
      theme: AppTheme.light(),
      home: Scaffold(
        body: SingleChildScrollView(
          child: StatefulBuilder(
            builder: (context, setState) => ShortcutsCard(
              api: api,
              state: state,
              error: null,
              onChanged: (value) => setState(() => state = value),
              onReload: () {},
            ),
          ),
        ),
      ),
    ),
  );
  return api;
}

const _popup = ValueKey('capture-popup');

Future<void> _start(WidgetTester tester, [Key key = _popup]) async {
  await tester.tap(find.byKey(key));
  await tester.pump();
}

/// Değiştiricileri sırayla basılı tutup tuşa basar.
Future<void> _chord(
  WidgetTester tester,
  List<LogicalKeyboardKey> modifiers,
  LogicalKeyboardKey key, {
  PhysicalKeyboardKey? physical,
}) async {
  for (final m in modifiers) {
    await tester.sendKeyDownEvent(m);
  }
  await tester.sendKeyDownEvent(key, physicalKey: physical);
  await tester.sendKeyUpEvent(key, physicalKey: physical);
  for (final m in modifiers.reversed) {
    await tester.sendKeyUpEvent(m);
  }
  await tester.pumpAndSettle();
}

const _alt = LogicalKeyboardKey.altLeft;
const _shift = LogicalKeyboardKey.shiftLeft;

void main() {
  testWidgets('Canlı değiştirici gösterimi, denetim ve kayıt', (tester) async {
    final api = await _pump(tester);
    expect(find.textContaining('etkin olan kısayolu atamayın'), findsOneWidget);
    expect(find.text('Atanmamış'), findsOneWidget);
    await _start(tester);
    expect(find.text('Yeni kısayola basın…'), findsOneWidget);
    await tester.sendKeyDownEvent(_alt);
    await tester.sendKeyDownEvent(_shift);
    await tester.pump();
    expect(find.text('Alt+Shift+…'), findsOneWidget);
    await tester.sendKeyUpEvent(_shift);
    await tester.pump();
    expect(find.text('Alt+…'), findsOneWidget);
    await tester.sendKeyDownEvent(LogicalKeyboardKey.keyT);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.keyT);
    await tester.sendKeyUpEvent(_alt);
    await tester.pumpAndSettle();
    expect(api.checks, [('popup', 'Alt+T')]);
    expect(api.patches, [('popup', 'Alt+T', false)]);
    expect(find.text('Alt+T'), findsOneWidget);
  });

  test('Harf klavye düzeninden alınır (Türkçe Q: ı, i, ş; Shift+rakam)', () {
    String? name(LogicalKeyboardKey logical, PhysicalKeyboardKey physical) => keyName(
      KeyDownEvent(logicalKey: logical, physicalKey: physical, timeStamp: Duration.zero),
    );
    // Türkçe Q'da "i" tuşu fiziksel olarak US kesme işaretinin yerindedir.
    expect(name(LogicalKeyboardKey.keyI, PhysicalKeyboardKey.quote), 'I');
    expect(name(const LogicalKeyboardKey(0x131), PhysicalKeyboardKey.keyI), 'I');
    expect(name(const LogicalKeyboardKey(0x15f), PhysicalKeyboardKey.semicolon), 'Ş');
    // Türkçe F: fiziksel Q konumu "f" üretir.
    expect(name(LogicalKeyboardKey.keyF, PhysicalKeyboardKey.keyQ), 'F');
    expect(name(LogicalKeyboardKey.exclamation, PhysicalKeyboardKey.digit1), '1');
    // Latin dışı düzen: fiziksel harf.
    expect(name(const LogicalKeyboardKey(0x439), PhysicalKeyboardKey.keyQ), 'Q');
    expect(name(LogicalKeyboardKey.f12, PhysicalKeyboardKey.f12), 'F12');
    expect(name(LogicalKeyboardKey.space, PhysicalKeyboardKey.space), 'Space');
  });

  testWidgets('Esc iptal eder, Backspace kaldırır, Tab gezinmeye kalır', (tester) async {
    final api = await _pump(tester);
    await _start(tester);
    await _chord(tester, [], LogicalKeyboardKey.escape);
    expect(find.text('Yeni kısayola basın…'), findsNothing);
    await _start(tester);
    await _chord(tester, [], LogicalKeyboardKey.tab);
    expect(find.text('Yeni kısayola basın…'), findsNothing);
    expect(api.checks, isEmpty);
    expect(api.patches, isEmpty);
    await _start(tester);
    await _chord(tester, [], LogicalKeyboardKey.backspace);
    expect(api.checks, isEmpty);
    expect(api.patches, [('popup', '', false)]);
  });

  testWidgets('Klavyeyle yakalama başlatılır', (tester) async {
    final api = await _pump(tester);
    Focus.of(tester.element(find.text('Alt+Q'))).requestFocus();
    await tester.pump();
    await _chord(tester, [], LogicalKeyboardKey.enter);
    expect(find.text('Yeni kısayola basın…'), findsOneWidget);
    await _chord(tester, [LogicalKeyboardKey.controlLeft], LogicalKeyboardKey.enter);
    expect(api.checks, [('popup', 'Ctrl+Return')]);
  });

  testWidgets('Çakışmada kaydedilmez', (tester) async {
    final api = await _pump(tester);
    api.conflict = (app: 'Spectacle', action: 'Bölge yakala');
    await _start(tester);
    await _chord(tester, [LogicalKeyboardKey.metaLeft, _shift], LogicalKeyboardKey.keyS);
    expect(api.checks, [('popup', 'Meta+Shift+S')]);
    expect(api.patches, isEmpty);
    expect(
      find.text('Bu kısayolu Spectacle (Bölge yakala) kullanıyor; başka bir kısayol seçin'),
      findsOneWidget,
    );
  });

  testWidgets('Uyarıda onay istenir; onaylanırsa force gönderilir', (tester) async {
    final api = await _pump(tester);
    api.warning = 'Bu tuş sık kullanılır.';
    await _start(tester);
    await _chord(tester, [LogicalKeyboardKey.controlLeft], LogicalKeyboardKey.keyC);
    expect(find.text('Bu tuş sık kullanılır.'), findsOneWidget);
    await tester.tap(find.text('Vazgeç'));
    await tester.pumpAndSettle();
    expect(api.patches, isEmpty);
    await _start(tester);
    await _chord(tester, [LogicalKeyboardKey.controlLeft], LogicalKeyboardKey.keyC);
    await tester.tap(find.text('Yine de ata'));
    await tester.pumpAndSettle();
    expect(api.patches, [('popup', 'Ctrl+C', true)]);
  });

  testWidgets('Elle yazma ve varsayılana dönme; daemon hatası gösterilir', (tester) async {
    final api = await _pump(tester, body: _body('Meta+T'));
    await tester.tap(find.text('Varsayılana dön').first);
    await tester.pumpAndSettle();
    expect(api.patches, [('popup', 'Alt+Q', false)]);
    api.patchError = const DaemonException('invalid_shortcut', 'Geçersiz kısayol');
    await tester.tap(find.text('Elle yaz').first);
    await tester.pumpAndSettle();
    await tester.enterText(find.byKey(const ValueKey('manual-popup')), 'Meta + F2');
    await tester.tap(find.text('Uygula'));
    await tester.pumpAndSettle();
    expect(api.checks.last, ('popup', 'Meta+F2'));
    expect(find.text('Geçersiz kısayol'), findsOneWidget);
  });

  testWidgets('Desteklenmeyen masaüstünde açıklama ve elle ayar ipucu', (tester) async {
    await _pump(tester, body: {'supported': false, 'desktop': 'other', 'reason': 'Bu masaüstü desteklenmiyor.', 'items': []});
    expect(find.text('Bu masaüstü desteklenmiyor.'), findsOneWidget);
    expect(find.textContaining('translate-cli popup'), findsOneWidget);
    expect(find.byKey(_popup), findsNothing);
  });

  testWidgets('Dar alanda taşma yok', (tester) async {
    final api = await _pump(tester, size: const Size(330, 420));
    api.conflict = (app: 'Çok Uzun Adlı Bir Ekran Görüntüsü Uygulaması', action: 'Dikdörtgen bölge yakala');
    await tester.tap(find.text('Elle yaz').first);
    await tester.pumpAndSettle();
    await _start(tester);
    await _chord(tester, [_alt], LogicalKeyboardKey.keyS);
    expect(tester.takeException(), isNull);
  });
}
