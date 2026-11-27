import 'package:material_ui/material_ui.dart';
import 'package:flutter/services.dart';

import '../api/daemon_client.dart';
import '../languages.dart';

class SettingsPage extends StatefulWidget {
  const SettingsPage({
    super.key,
    required this.api,
    required this.config,
    required this.status,
    required this.onSaved,
  });

  final DaemonClient api;
  final DaemonConfig? config;
  final DaemonStatus? status;
  final VoidCallback onSaved;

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
  final _controllers = {
    for (final key in ['deeplApiKey', ..._numberFields.keys])
      key: TextEditingController(),
  };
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
      if (key == 'deeplApiKey' && entry.value.startsWith('••••')) continue;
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

  Widget _choice(
    String key,
    String label,
    List<DropdownMenuItem<String>> options,
    String value,
  ) => InputDecorator(
    decoration: InputDecoration(labelText: label),
    child: DropdownButtonHideUnderline(
      child: DropdownButton<String>(
        isExpanded: true,
        value: value,
        items: options,
        onChanged: _saving
            ? null
            : (next) => setState(() => _draft[key] = next!),
      ),
    ),
  );

  @override
  Widget build(BuildContext context) {
    final config = widget.config;
    final status = widget.status;
    if (config == null) return const Center(child: Text('Ayarlar bekleniyor.'));
    final target = _draft['targetLanguage'] ?? config.targetLanguage;
    final alternate = _draft['alternateLanguage'] ?? config.alternateLanguage;
    return Form(
      key: _form,
      child: ListView(
        children: [
          _choice('targetLanguage', 'Hedef dil', languageItems(target), target),
          _choice(
            'alternateLanguage',
            'Alternatif dil',
            languageItems(alternate),
            alternate,
          ),
          _choice('engine', 'Motor', const [
            DropdownMenuItem(value: 'auto', child: Text('Otomatik')),
            DropdownMenuItem(value: 'online', child: Text('Çevrimiçi')),
            DropdownMenuItem(value: 'offline', child: Text('Çevrimdışı')),
          ], _draft['engine'] ?? config.engine),
          _choice('onlineProvider', 'Çevrimiçi sağlayıcı', const [
            DropdownMenuItem(value: 'google', child: Text('Google')),
            DropdownMenuItem(value: 'deepl', child: Text('DeepL')),
          ], _draft['onlineProvider'] ?? config.onlineProvider),
          TextFormField(
            controller: _controllers['deeplApiKey'],
            obscureText: true,
            enabled: !_saving,
            autocorrect: false,
            enableSuggestions: false,
            onChanged: (value) => _draft['deeplApiKey'] = value,
            decoration: const InputDecoration(labelText: 'DeepL API anahtarı'),
          ),
          for (final field in _numberFields.entries)
            TextFormField(
              controller: _controllers[field.key],
              enabled: !_saving,
              keyboardType: TextInputType.number,
              inputFormatters: [FilteringTextInputFormatter.digitsOnly],
              validator: (value) => int.tryParse(value ?? '') == null
                  ? 'Geçerli bir sayı girin.'
                  : null,
              onChanged: (value) => _draft[field.key] = value,
              decoration: InputDecoration(labelText: field.value),
            ),
          const SizedBox(height: 16),
          Align(
            alignment: Alignment.centerLeft,
            child: FilledButton(
              onPressed: _saving ? null : _save,
              child: const Text('Kaydet'),
            ),
          ),
          if (_feedback case final feedback?)
            Text(
              feedback,
              style: _saved
                  ? null
                  : TextStyle(color: Theme.of(context).colorScheme.error),
            ),
          const SizedBox(height: 16),
          if (status != null)
            Card(
              child: ListTile(
                title: const Text('Daemon durumu'),
                subtitle: Text(
                  'Sürüm ${status.version} · ${status.memoryMB} MB · '
                  '${status.online ? 'Çevrimiçi' : 'Çevrimdışı'}\n'
                  'Bellekteki modeller: ${status.models.isEmpty ? 'Yok' : status.models.join(', ')}',
                ),
              ),
            ),
        ],
      ),
    );
  }
}
