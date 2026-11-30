import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../api/daemon_client.dart';
import '../ui/theme.dart';
import 'shortcut_keys.dart';

const shortcutWarning =
    'Başka bir uygulamada etkin olan kısayolu atamayın. Uygulama içi kısayollar '
    '(tarayıcı, editör) otomatik algılanamaz.';

String conflictText(({String app, String action}) conflict) {
  final action = conflict.action.isEmpty ? '' : ' (${conflict.action})';
  return 'Bu kısayolu ${conflict.app}$action kullanıyor; başka bir kısayol seçin';
}

/// Ayarlar → Kısayollar. Değişiklikler "Kaydet" beklemeden hemen uygulanır.
class ShortcutsCard extends StatelessWidget {
  const ShortcutsCard({
    super.key,
    required this.api,
    required this.state,
    required this.error,
    required this.onChanged,
    required this.onReload,
  });

  final DaemonClient api;

  /// `null`: henüz alınmadı.
  final ShortcutState? state;
  final String? error;
  final ValueChanged<ShortcutState> onChanged;
  final VoidCallback onReload;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final muted = TextStyle(fontSize: 12.5, color: scheme.onSurfaceVariant);
    final state = this.state;
    Widget padded(Widget child) => Padding(padding: const EdgeInsets.all(16), child: child);

    final Widget body;
    if (state == null) {
      body = padded(
        error == null
            ? Text('Kısayollar alınıyor…', style: muted)
            : Wrap(
                spacing: 12,
                runSpacing: 8,
                crossAxisAlignment: WrapCrossAlignment.center,
                children: [
                  Text('Kısayollar alınamadı: $error', style: TextStyle(fontSize: 12.5, color: scheme.error)),
                  OutlinedButton(onPressed: onReload, child: const Text('Yeniden dene')),
                ],
              ),
      );
    } else if (!state.supported) {
      body = padded(
        Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Text(state.reason ?? 'Kısayollar bu masaüstünde uygulamadan değiştirilemiyor.'),
            const SizedBox(height: 8),
            Text(
              'Elle ayarlamak için masaüstünüzün klavye kısayolu ayarlarında '
              '${state.desktop == 'gnome' ? '(Ayarlar → Klavye → Özel kısayollar) ' : ''}'
              '${state.desktop == 'kde' ? '(Sistem Ayarları → Klavye → Kısayollar) ' : ''}'
              'şu komutlara tuş atayın:',
              style: muted,
            ),
            const SizedBox(height: 6),
            const SelectableText(
              'Seçimi çevir: translate-cli popup\nEkrandan çevir: translate-cli ocr',
              style: TextStyle(fontFamily: 'monospace', fontSize: 12.5, height: 1.5),
            ),
            const SizedBox(height: 10),
            Text(shortcutWarning, style: muted),
            const SizedBox(height: 8),
            OutlinedButton(onPressed: onReload, child: const Text('Yeniden dene')),
          ],
        ),
      );
    } else {
      body = Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          padded(
            Row(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                const Icon(Icons.warning_amber_rounded, size: 18, color: AppTheme.offline),
                const SizedBox(width: 10),
                Expanded(child: Text(shortcutWarning, style: muted)),
              ],
            ),
          ),
          for (final item in state.items) ...[
            const Divider(indent: 16, endIndent: 16),
            _ShortcutRow(key: ValueKey('shortcut-${item.id}'), api: api, item: item, onChanged: onChanged),
          ],
        ],
      );
    }
    return Card(child: SizedBox(width: double.infinity, child: body));
  }
}

class _ShortcutRow extends StatefulWidget {
  const _ShortcutRow({super.key, required this.api, required this.item, required this.onChanged});
  final DaemonClient api;
  final ShortcutItem item;
  final ValueChanged<ShortcutState> onChanged;

  @override
  State<_ShortcutRow> createState() => _ShortcutRowState();
}

class _ShortcutRowState extends State<_ShortcutRow> {
  final _focus = FocusNode();
  final _manual = TextEditingController();
  bool _capturing = false, _typing = false, _busy = false;
  List<String> _modifiers = const [];
  String? _error;

  @override
  void initState() {
    super.initState();
    _focus.addListener(() {
      if (!_focus.hasFocus && _capturing) setState(() => _capturing = false);
    });
  }

  @override
  void dispose() {
    _focus.dispose();
    _manual.dispose();
    super.dispose();
  }

  void _startCapture() {
    _focus.requestFocus();
    setState(() {
      _capturing = true;
      _modifiers = const [];
      _error = null;
    });
  }

  KeyEventResult _onKey(FocusNode node, KeyEvent event) {
    if (!_capturing) return KeyEventResult.ignored;
    if (event is KeyUpEvent || isModifierKey(event.logicalKey)) {
      setState(() => _modifiers = pressedModifiers());
      return KeyEventResult.handled;
    }
    if (event is! KeyDownEvent) return KeyEventResult.handled;
    final modifiers = pressedModifiers();
    final key = event.logicalKey;
    // Yalın Tab (ve Shift+Tab) klavyeyle gezinmeye bırakılır.
    if (key == LogicalKeyboardKey.tab && modifiers.every((m) => m == 'Shift')) {
      setState(() => _capturing = false);
      return KeyEventResult.ignored;
    }
    if (modifiers.isEmpty && key == LogicalKeyboardKey.escape) {
      setState(() => _capturing = false);
      return KeyEventResult.handled;
    }
    if (modifiers.isEmpty && key == LogicalKeyboardKey.backspace) {
      setState(() => _capturing = false);
      _apply('');
      return KeyEventResult.handled;
    }
    final name = keyName(event);
    if (name == null) {
      setState(() => _error = 'Bu tuş tanınmadı; başka bir tuş deneyin ya da elle yazın.');
      return KeyEventResult.handled;
    }
    setState(() => _capturing = false);
    _apply([...modifiers, name].join('+'));
    return KeyEventResult.handled;
  }

  Future<bool> _confirm(String keys, String warning) async =>
      await showDialog<bool>(
        context: context,
        builder: (context) => AlertDialog(
          title: Text('$keys atansın mı?'),
          content: Text(warning),
          actions: [
            TextButton(onPressed: () => Navigator.pop(context, false), child: const Text('Vazgeç')),
            FilledButton(onPressed: () => Navigator.pop(context, true), child: const Text('Yine de ata')),
          ],
        ),
      ) ??
      false;

  /// Önce denetler; çakışma varsa kaydetmez, uyarı varsa onay ister.
  /// Boş değer kısayolu kaldırır.
  Future<void> _apply(String keys) async {
    if (_busy) return;
    final id = widget.item.id;
    setState(() {
      _busy = true;
      _error = null;
    });
    try {
      var value = keys;
      var force = false;
      if (value != widget.item.keys) {
        if (value.isNotEmpty) {
          final check = await widget.api.checkShortcut(id, value);
          if (!mounted) return;
          if (check.conflict case final conflict?) {
            setState(() => _error = conflictText(conflict));
            return;
          }
          if (check.normalized.isNotEmpty) value = check.normalized;
          if (check.warning case final warning? when warning.isNotEmpty) {
            if (!await _confirm(value, warning) || !mounted) return;
            force = true;
          } else if (!check.ok) {
            setState(() => _error = '$value kısayol olarak kullanılamıyor.');
            return;
          }
        }
        final state = await widget.api.setShortcut(id, value, force: force);
        if (!mounted) return;
        widget.onChanged(state);
      }
      setState(() {
        _typing = false;
        _manual.clear();
      });
    } catch (error) {
      if (mounted) setState(() => _error = errorText(error));
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  void _submitManual() {
    final keys = _manual.text.replaceAll(' ', '');
    if (keys.isNotEmpty) _apply(keys);
  }

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final muted = TextStyle(fontSize: 12.5, color: scheme.onSurfaceVariant);
    final item = widget.item;
    final capture = _capturing
        ? (_modifiers.isEmpty ? 'Yeni kısayola basın…' : '${_modifiers.join('+')}+…')
        : (item.keys.isEmpty ? 'Atanmamış' : item.keys);
    return Padding(
      padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 12),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(item.label, style: const TextStyle(fontSize: 14, fontWeight: FontWeight.w600)),
          const SizedBox(height: 2),
          Text('Varsayılan: ${item.defaultKeys.isEmpty ? 'yok' : item.defaultKeys}', style: muted),
          const SizedBox(height: 8),
          Wrap(
            spacing: 8,
            runSpacing: 8,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [
              Focus(
                canRequestFocus: false,
                skipTraversal: true,
                onKeyEvent: _onKey,
                child: Tooltip(
                  message: 'Kısayolu değiştirmek için tıklayın',
                  child: OutlinedButton.icon(
                    key: ValueKey('capture-${item.id}'),
                    focusNode: _focus,
                    onPressed: _busy ? null : _startCapture,
                    style: _capturing
                        ? OutlinedButton.styleFrom(side: BorderSide(color: scheme.primary, width: 1.5))
                        : null,
                    icon: const Icon(Icons.keyboard_outlined, size: 18),
                    label: Text(capture),
                  ),
                ),
              ),
              TextButton(
                onPressed: _busy ? null : () => setState(() => _typing = !_typing),
                child: const Text('Elle yaz'),
              ),
              TextButton(
                onPressed: _busy || item.keys == item.defaultKeys ? null : () => _apply(item.defaultKeys),
                child: const Text('Varsayılana dön'),
              ),
            ],
          ),
          if (_capturing) ...[
            const SizedBox(height: 6),
            Text(
              'Esc: iptal · Backspace: kaldır. Basınca bir şey olmuyorsa tuşu masaüstü '
              'yakalıyordur; “Elle yaz” alanını kullanın.',
              style: muted,
            ),
          ],
          if (_typing) ...[
            const SizedBox(height: 8),
            Row(
              children: [
                Expanded(
                  child: TextField(
                    key: ValueKey('manual-${item.id}'),
                    controller: _manual,
                    enabled: !_busy,
                    autofocus: true,
                    autocorrect: false,
                    enableSuggestions: false,
                    onSubmitted: (_) => _submitManual(),
                    decoration: const InputDecoration(hintText: 'ör. Meta+Shift+T'),
                  ),
                ),
                const SizedBox(width: 8),
                OutlinedButton(onPressed: _busy ? null : _submitManual, child: const Text('Uygula')),
              ],
            ),
          ],
          if (_error case final error?) ...[
            const SizedBox(height: 8),
            Semantics(liveRegion: true, child: Text(error, style: TextStyle(fontSize: 12.5, color: scheme.error))),
          ],
        ],
      ),
    );
  }
}
