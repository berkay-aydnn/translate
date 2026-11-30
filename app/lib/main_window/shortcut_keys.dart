import 'package:flutter/services.dart';

/// Basılan tuşları daemon'ın beklediği `Meta+Ctrl+Alt+Shift+Q` biçimine çevirir.
const _modifierOrder = ['Meta', 'Ctrl', 'Alt', 'Shift'];

String? _modifier(LogicalKeyboardKey key) {
  if (key == LogicalKeyboardKey.metaLeft ||
      key == LogicalKeyboardKey.metaRight ||
      key == LogicalKeyboardKey.meta ||
      key == LogicalKeyboardKey.superKey ||
      key == LogicalKeyboardKey.hyper) {
    return 'Meta';
  }
  if (key == LogicalKeyboardKey.controlLeft ||
      key == LogicalKeyboardKey.controlRight ||
      key == LogicalKeyboardKey.control) {
    return 'Ctrl';
  }
  if (key == LogicalKeyboardKey.altLeft ||
      key == LogicalKeyboardKey.altRight ||
      key == LogicalKeyboardKey.alt) {
    return 'Alt';
  }
  if (key == LogicalKeyboardKey.shiftLeft ||
      key == LogicalKeyboardKey.shiftRight ||
      key == LogicalKeyboardKey.shift) {
    return 'Shift';
  }
  return null;
}

bool isModifierKey(LogicalKeyboardKey key) =>
    _modifier(key) != null || key == LogicalKeyboardKey.altGraph;

/// Şu an basılı değiştiriciler, sabit sırada.
List<String> pressedModifiers() {
  final keyboard = HardwareKeyboard.instance;
  final pressed = <String>{};
  for (final physical in keyboard.physicalKeysPressed) {
    final logical = keyboard.lookUpLayout(physical);
    if (logical == null) continue;
    var name = _modifier(logical);
    // X11/XKB, Shift basılıyken Alt tuşunu "Meta" olarak bildirir.
    if (name == 'Meta' &&
        (physical == PhysicalKeyboardKey.altLeft ||
            physical == PhysicalKeyboardKey.altRight)) {
      name = 'Alt';
    }
    if (name != null) pressed.add(name);
  }
  return [for (final name in _modifierOrder) if (pressed.contains(name)) name];
}

final _named = <LogicalKeyboardKey, String>{
  LogicalKeyboardKey.space: 'Space',
  LogicalKeyboardKey.enter: 'Return',
  LogicalKeyboardKey.numpadEnter: 'Enter',
  LogicalKeyboardKey.tab: 'Tab',
  LogicalKeyboardKey.escape: 'Esc',
  LogicalKeyboardKey.backspace: 'Backspace',
  LogicalKeyboardKey.delete: 'Del',
  LogicalKeyboardKey.insert: 'Ins',
  LogicalKeyboardKey.home: 'Home',
  LogicalKeyboardKey.end: 'End',
  LogicalKeyboardKey.pageUp: 'PgUp',
  LogicalKeyboardKey.pageDown: 'PgDown',
  LogicalKeyboardKey.arrowUp: 'Up',
  LogicalKeyboardKey.arrowDown: 'Down',
  LogicalKeyboardKey.arrowLeft: 'Left',
  LogicalKeyboardKey.arrowRight: 'Right',
  LogicalKeyboardKey.printScreen: 'Print',
  LogicalKeyboardKey.pause: 'Pause',
};

final _digits = <PhysicalKeyboardKey, String>{
  PhysicalKeyboardKey.digit0: '0',
  PhysicalKeyboardKey.digit1: '1',
  PhysicalKeyboardKey.digit2: '2',
  PhysicalKeyboardKey.digit3: '3',
  PhysicalKeyboardKey.digit4: '4',
  PhysicalKeyboardKey.digit5: '5',
  PhysicalKeyboardKey.digit6: '6',
  PhysicalKeyboardKey.digit7: '7',
  PhysicalKeyboardKey.digit8: '8',
  PhysicalKeyboardKey.digit9: '9',
};

/// Değiştirici olmayan tuşun adı; adlandırılamıyorsa `null`.
///
/// Harfler klavye düzeninin ürettiği mantıksal tuştan okunur (Türkçe Q/F'de
/// tuşun üstündeki harf). Rakam sırası Shift ile simgeye dönüştüğü için
/// fiziksel tuştan, Latin dışı düzenlerde harf yine fiziksel tuştan alınır.
String? keyName(KeyEvent event) {
  final logical = event.logicalKey;
  if (_named[logical] case final name?) return name;
  final label = logical.keyLabel;
  if (RegExp(r'^F([1-9]|1[0-9]|2[0-4])$').hasMatch(label)) return label;
  if (_digits[event.physicalKey] case final digit?) return digit;
  if (label.startsWith('Numpad ') && label.length == 8) return label[7];
  if (label.length == 1) {
    // Türkçe noktalı/noktasız i, kısayolda tek bir "I" tuşudur.
    if (label == 'İ' || label == 'ı') return 'I';
    final upper = label.toUpperCase();
    if (RegExp(r'^[!-~ÇĞÖŞÜ]$').hasMatch(upper)) return upper;
  }
  final physical = event.physicalKey.usbHidUsage;
  final first = PhysicalKeyboardKey.keyA.usbHidUsage;
  if (physical >= first && physical < first + 26) {
    return String.fromCharCode(0x41 + physical - first);
  }
  return null;
}
