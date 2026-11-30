import 'package:material_ui/material_ui.dart';
import 'package:flutter/services.dart';

import '../api/daemon_client.dart';
import '../ui/theme.dart';
import '../ui/widgets.dart';
import 'api_key_help.dart';
import 'shortcuts_card.dart';

class SettingsPage extends StatefulWidget {
  const SettingsPage({
    super.key,
    required this.api,
    required this.config,
    required this.status,
    required this.onSaved,
    this.shortcuts,
    this.shortcutsError,
    this.onShortcutsChanged,
    this.onReloadShortcuts,
    this.focusShortcuts = false,
    this.onShortcutsFocused,
    this.openUrl = openWithXdg,
  });

  final DaemonClient api;
  final DaemonConfig? config;
  final DaemonStatus? status;
  final VoidCallback onSaved;
  final ShortcutState? shortcuts;
  final String? shortcutsError;
  final ValueChanged<ShortcutState>? onShortcutsChanged;
  final VoidCallback? onReloadShortcuts;

  /// Açılışta Kısayollar kartına kaydır (Eklentiler'deki "Değiştir").
  final bool focusShortcuts;
  final VoidCallback? onShortcutsFocused;
  final Future<void> Function(String url) openUrl;

  @override
  State<SettingsPage> createState() => _SettingsPageState();
}

class _SettingsPageState extends State<SettingsPage> {
  final _form = GlobalKey<FormState>();
  final _draft = <String, String>{};
  static const _numberFields = {
    'onlineTimeoutMs': 'Çevrimiçi zaman aşımı (ms)',
    'offlineIdleUnloadSeconds': 'Yerel modeli boşaltma süresi (sn)',
    'historyLimit': 'Geçmiş limiti',
  };
  static const _keyFields = ['googleApiKey', 'deeplApiKey'];
  final _controllers = {
    for (final key in [..._keyFields, ..._numberFields.keys])
      key: TextEditingController(),
  };
  final _shortcutsKey = GlobalKey();
  bool _saving = false;
  String? _feedback;
  bool _saved = false;

  @override
  void initState() {
    super.initState();
    _sync();
  }

  @override
  void didUpdateWidget(SettingsPage oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.config != widget.config) _sync();
  }

  void _sync([DaemonConfig? config]) {
    final fields = (config ?? widget.config)?.fields;
    if (fields == null) return;
    for (final entry in _controllers.entries) {
      final value = _draft[entry.key] ?? fields[entry.key].toString();
      if (entry.value.text != value) entry.value.text = value;
    }
  }

  @override
  void dispose() {
    for (final controller in _controllers.values) {
      controller.dispose();
    }
    super.dispose();
  }

  Future<void> _save() async {
    if (!_form.currentState!.validate()) return;
    final baseline = widget.config!.fields;
    final changes = <String, dynamic>{};
    for (final entry in _draft.entries) {
      final key = entry.key;
      if (_keyFields.contains(key) && entry.value.startsWith('••••')) continue;
      final value = _numberFields.containsKey(key)
          ? int.parse(entry.value)
          : entry.value;
      if (baseline[key] != value) changes[key] = value;
    }
    setState(() {
      _saving = true;
      _feedback = null;
    });
    try {
      final saved = changes.isEmpty
          ? widget.config!
          : await widget.api.updateConfig(changes);
      if (!mounted) return;
      setState(() {
        _draft.clear();
        _sync(saved);
        _feedback = 'Ayarlar kaydedildi.';
        _saved = true;
      });
      widget.onSaved();
    } catch (error) {
      if (mounted) {
        setState(() {
          _feedback = errorText(error);
          _saved = false;
        });
      }
    } finally {
      if (mounted) setState(() => _saving = false);
    }
  }

  void _message(String text) => ScaffoldMessenger.of(context)
    ..hideCurrentSnackBar()
    ..showSnackBar(SnackBar(content: Text(text)));

  Future<void> _openUrl(String url) async {
    try {
      await widget.openUrl(url);
    } catch (_) {
      if (mounted) _message('Bağlantı açılamadı; kopyalayıp tarayıcıya yapıştırın.');
    }
  }

  Future<void> _copy(String text) async {
    try {
      await widget.api.copy(text);
      if (mounted) _message('Kopyalandı');
    } catch (error) {
      if (mounted) _message(errorText(error));
    }
  }

  /// Ayar satırı: solda başlık + açıklama, sağda denetim.
  Widget _row(String title, String? help, Widget control, {double width = 220}) {
    final scheme = Theme.of(context).colorScheme;
    return Padding(
      padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 12),
      child: Row(
        children: [
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(title, style: const TextStyle(fontSize: 14, fontWeight: FontWeight.w600)),
                if (help != null) ...[
                  const SizedBox(height: 2),
                  Text(help, style: TextStyle(fontSize: 12.5, color: scheme.onSurfaceVariant)),
                ],
              ],
            ),
          ),
          const SizedBox(width: 16),
          SizedBox(width: width, child: Align(alignment: Alignment.centerRight, child: control)),
        ],
      ),
    );
  }

  Widget _group(List<Widget> rows) => Card(
    child: Column(
      children: [
        for (final (i, row) in rows.indexed) ...[
          if (i > 0) const Divider(indent: 16, endIndent: 16),
          row,
        ],
      ],
    ),
  );

  Widget _segmented(String key, Map<String, String> options, String value) => SegmentedButton<String>(
    showSelectedIcon: false,
    style: SegmentedButton.styleFrom(visualDensity: VisualDensity.compact),
    segments: [for (final e in options.entries) ButtonSegment(value: e.key, label: Text(e.value))],
    selected: {value},
    onSelectionChanged: _saving ? null : (s) => setState(() => _draft[key] = s.first),
  );

  Widget _numberField(String key, String suffix) => TextFormField(
    controller: _controllers[key],
    enabled: !_saving,
    keyboardType: TextInputType.number,
    textAlign: TextAlign.right,
    inputFormatters: [FilteringTextInputFormatter.digitsOnly],
    validator: (value) => int.tryParse(value ?? '') == null ? 'Sayı girin' : null,
    onChanged: (value) => setState(() => _draft[key] = value),
    decoration: InputDecoration(suffixText: suffix),
  );

  /// Seçili sağlayıcının anahtar satırı ve anahtar yoksa bilgi satırı.
  List<Widget> _keyRows(DaemonConfig config, String provider) {
    final google = provider == 'google';
    if (google && config.hasGoogleApiKey == null) {
      return [_notice('Çalışan daemon eski: Google Cloud anahtarı için daemon\'ı güncelleyin.')];
    }
    final key = google ? 'googleApiKey' : 'deeplApiKey';
    final saved = google ? config.hasGoogleApiKey! : config.hasDeeplApiKey;
    final missing = _draft[key]?.trim().isEmpty ?? !saved;
    final onlineOnly = (_draft['engine'] ?? config.engine) == 'online';
    return [
      _row(
        google ? 'Google Cloud API anahtarı' : 'DeepL API anahtarı',
        google
            ? 'Cloud Translation API etkin olmalı. Kullanım Google hesabınıza yansır.'
            : 'Kullanım DeepL hesabınıza yansır.',
        TextFormField(
          key: ValueKey(key),
          controller: _controllers[key],
          obscureText: true,
          enabled: !_saving,
          autocorrect: false,
          enableSuggestions: false,
          // Maskeli değerin üstüne yazılanlar gönderilmez; sessizce kaybolmasın.
          validator: (value) => value != null && value.contains('•') && value != config.fields[key]
              ? 'Alanı temizleyip anahtarı girin'
              : null,
          onChanged: (value) => setState(() => _draft[key] = value),
          decoration: InputDecoration(hintText: google ? 'AIza…' : 'xxxxxxxx:fx'),
        ),
        width: 260,
      ),
      ApiKeyHelp(key: ValueKey('help-$key'), google: google, onOpen: _openUrl, onCopy: _copy),
      if (missing)
        _notice(onlineOnly
            ? 'Anahtar girilmedi: çevrimiçi motor için anahtar gerekli'
            : 'Anahtar girilmedi: çeviriler çevrimdışı yapılır'),
    ];
  }

  Widget _notice(String text) {
    final scheme = Theme.of(context).colorScheme;
    return Padding(
      padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 12),
      child: Row(
        children: [
          const Icon(Icons.info_outline, size: 18, color: AppTheme.offline),
          const SizedBox(width: 10),
          Expanded(child: Text(text, style: TextStyle(fontSize: 12.5, color: scheme.onSurfaceVariant))),
        ],
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final config = widget.config;
    final status = widget.status;
    final scheme = Theme.of(context).colorScheme;
    if (config == null) return const EmptyState(icon: Icons.hourglass_empty, title: 'Ayarlar yükleniyor…');
    final target = _draft['targetLanguage'] ?? config.targetLanguage;
    final alternate = _draft['alternateLanguage'] ?? config.alternateLanguage;
    final provider = _draft['onlineProvider'] ?? config.onlineProvider;
    final dirty = _draft.isNotEmpty;
    if (widget.focusShortcuts) {
      WidgetsBinding.instance.addPostFrameCallback((_) {
        final target = _shortcutsKey.currentContext;
        if (!mounted || target == null) return;
        Scrollable.ensureVisible(target);
        widget.onShortcutsFocused?.call();
      });
    }
    return Form(
      key: _form,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          PageHeader(
            title: 'Ayarlar',
            subtitle: 'Değişiklikler daemon\'a kaydedilir ve hemen uygulanır.',
            actions: [
              if (_feedback case final feedback?)
                Padding(
                  padding: const EdgeInsets.only(right: 12),
                  child: Text(feedback, style: TextStyle(fontSize: 13, color: _saved ? AppTheme.online : scheme.error)),
                ),
              FilledButton(onPressed: _saving || !dirty ? null : _save, child: const Text('Kaydet')),
            ],
          ),
          Expanded(
            child: SingleChildScrollView(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [
                if (status != null) _statusCard(status),
                const SectionLabel('Dil'),
                _group([
                  _row('Hedef dil', 'Seçili metin bu dile çevrilir.',
                      LanguageButton(value: target, onChanged: (v) => setState(() => _draft['targetLanguage'] = v))),
                  _row('Alternatif dil', 'Metin zaten hedef dildeyse bu dile çevrilir.',
                      LanguageButton(value: alternate, onChanged: (v) => setState(() => _draft['alternateLanguage'] = v))),
                ]),
                const SectionLabel('Çeviri motoru'),
                _group([
                  _notice('Çeviriler bilgisayarınızda yapılır: ücretsiz, sınırsız, hesap ve internet gerekmez.'),
                  Theme(
                    data: Theme.of(context).copyWith(dividerColor: Colors.transparent),
                    child: ExpansionTile(
                      key: const ValueKey('advanced'),
                      title: const Text('Gelişmiş (isteğe bağlı)', style: TextStyle(fontSize: 14, fontWeight: FontWeight.w600)),
                      subtitle: Text('Kendi DeepL ya da Google Cloud anahtarınızla çevrimiçi çeviri',
                          style: TextStyle(fontSize: 12.5, color: scheme.onSurfaceVariant)),
                      initiallyExpanded: config.engine == 'online' || config.hasDeeplApiKey || (config.hasGoogleApiKey ?? false),
                      maintainState: true,
                      children: [
                        _row('Motor', 'Otomatik: anahtar ve internet varsa çevrimiçi, yoksa yerel model.',
                            _segmented('engine', const {'auto': 'Otomatik', 'online': 'Çevrimiçi', 'offline': 'Yerel'}, _draft['engine'] ?? config.engine),
                            width: 280),
                        _row('Çevrimiçi sağlayıcı', 'Metinler seçtiğiniz hizmete gönderilir.',
                            _segmented('onlineProvider', const {'google': 'Google Cloud', 'deepl': 'DeepL'}, provider),
                            width: 260),
                        ..._keyRows(config, provider),
                        _row('Çevrimiçi zaman aşımı', 'Bu süre aşılırsa yerel modele geçilir.', _numberField('onlineTimeoutMs', 'ms'), width: 140),
                      ],
                    ),
                  ),
                ]),
                const SectionLabel('Kaynak kullanımı'),
                _group([
                  _row('Yerel modeli boşaltma', 'Kullanılmayan yerel model bu süre sonunda bellekten atılır.',
                      _numberField('offlineIdleUnloadSeconds', 'sn'), width: 140),
                  _row('Geçmiş', 'Saklanacak çeviri sayısı (0 = kapalı).', _numberField('historyLimit', 'kayıt'), width: 140),
                ]),
                SectionLabel('Kısayollar', key: _shortcutsKey),
                ShortcutsCard(
                  api: widget.api,
                  state: widget.shortcuts,
                  error: widget.shortcutsError,
                  onChanged: (state) => widget.onShortcutsChanged?.call(state),
                  onReload: () => widget.onReloadShortcuts?.call(),
                ),
                const SizedBox(height: 16),
                ],
              ),
            ),
          ),
        ],
      ),
    );
  }

  Widget _statusCard(DaemonStatus status) {
    final scheme = Theme.of(context).colorScheme;
    Widget stat(String label, String value, {Color? color}) => Expanded(
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(label, style: TextStyle(fontSize: 12, color: scheme.onSurfaceVariant)),
          const SizedBox(height: 4),
          Text(value, style: TextStyle(fontSize: 16, fontWeight: FontWeight.w600, color: color)),
        ],
      ),
    );
    return Card(
      child: Padding(
        padding: const EdgeInsets.all(16),
        child: Row(
          children: [
            // Anahtar yokken ya da yerel motorda da false: internet bağlantısını göstermez.
            stat('Çevrimiçi çeviri', status.online ? 'Hazır' : 'Kullanılmıyor', color: status.online ? AppTheme.online : AppTheme.offline),
            stat('Daemon belleği', '${status.memoryMB} MB'),
            stat('Yerel model', status.models.isEmpty ? 'Yüklü değil' : status.models.join(', ')),
            stat('Sürüm', status.version),
          ],
        ),
      ),
    );
  }
}
