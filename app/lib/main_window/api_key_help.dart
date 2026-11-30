import 'dart:io';

import 'package:material_ui/material_ui.dart';

/// Bağlantıyı varsayılan tarayıcıda açar; açılamazsa istisna atar.
Future<void> openWithXdg(String url) =>
    Process.start('xdg-open', [url], mode: ProcessStartMode.detached);

const deeplKeyUrl = 'https://www.deepl.com/pro-api';
const googleKeyUrl = 'https://cloud.google.com/translate/docs/setup';

/// API anahtarı alanının altındaki "Nasıl alınır?" yardımı.
class ApiKeyHelp extends StatefulWidget {
  const ApiKeyHelp({super.key, required this.google, required this.onOpen, required this.onCopy});
  final bool google;
  final ValueChanged<String> onOpen, onCopy;

  @override
  State<ApiKeyHelp> createState() => _ApiKeyHelpState();
}

class _ApiKeyHelpState extends State<ApiKeyHelp> {
  bool _open = false;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final muted = TextStyle(fontSize: 12.5, height: 1.4, color: scheme.onSurfaceVariant);
    final url = widget.google ? googleKeyUrl : deeplKeyUrl;
    return Padding(
      padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 6),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          TextButton.icon(
            onPressed: () => setState(() => _open = !_open),
            icon: Icon(_open ? Icons.expand_less : Icons.help_outline, size: 18),
            label: const Text('Nasıl alınır?'),
          ),
          if (_open) ...[
            const SizedBox(height: 4),
            Text(
              widget.google
                  ? 'Google Cloud\'da bir proje oluşturun, Cloud Translation API\'yi etkinleştirin, '
                        'projeye bir faturalandırma hesabı bağlayın ve API anahtarı oluşturun.'
                  : 'DeepL\'de bir API hesabı açın ve hesabınızdan API anahtarı alın.',
              style: const TextStyle(fontSize: 13, height: 1.4),
            ),
            const SizedBox(height: 4),
            Text(
              'Ücretsiz kota ve kart koşulları sağlayıcıya göre değişir; güncel koşulları sayfadan kontrol edin.'
              '${widget.google ? ' Google\'da ücretsiz kota aşılırsa ücret işleyebilir.' : ''}'
              ' Çevirdiğiniz metinler bu hizmete gönderilir.',
              style: muted,
            ),
            const SizedBox(height: 6),
            SelectableText(url, style: TextStyle(fontSize: 12.5, color: scheme.primary)),
            const SizedBox(height: 6),
            Wrap(
              spacing: 8,
              runSpacing: 8,
              children: [
                OutlinedButton.icon(
                  onPressed: () => widget.onOpen(url),
                  icon: const Icon(Icons.open_in_new, size: 16),
                  label: const Text('Bağlantıyı aç'),
                ),
                TextButton(onPressed: () => widget.onCopy(url), child: const Text('Bağlantıyı kopyala')),
              ],
            ),
            const SizedBox(height: 6),
          ],
        ],
      ),
    );
  }
}
