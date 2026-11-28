import 'package:material_ui/material_ui.dart';

/// Uygulamanın tek görsel kaynağı: renkler, köşeler ve bileşen temaları burada.
/// Sekmeler ve popup yalnızca bu temayı kullanır; tek tek renk/yarıçap tanımlamaz.
abstract final class AppTheme {
  static const seed = Color(0xFF3E63DD);
  static const radius = 14.0;
  static const radiusSmall = 10.0;

  /// Motor durum renkleri (açık ve koyu temada okunur kalacak tonlar).
  static const online = Color(0xFF2FA36B);
  static const offline = Color(0xFFD9922E);

  static ThemeData light() => _build(Brightness.light);
  static ThemeData dark() => _build(Brightness.dark);

  static ThemeData _build(Brightness brightness) {
    final dark = brightness == Brightness.dark;
    final base = ColorScheme.fromSeed(seedColor: seed, brightness: brightness);
    final scheme = base.copyWith(
      surface: dark ? const Color(0xFF14161B) : const Color(0xFFF7F8FA),
      surfaceContainerLowest: dark ? const Color(0xFF101216) : Colors.white,
      surfaceContainerLow: dark ? const Color(0xFF1A1D23) : const Color(0xFFFFFFFF),
      surfaceContainer: dark ? const Color(0xFF1F2229) : const Color(0xFFF0F2F5),
      surfaceContainerHigh: dark ? const Color(0xFF262A32) : const Color(0xFFE9ECF1),
      surfaceContainerHighest: dark ? const Color(0xFF2D323B) : const Color(0xFFE2E6EC),
      outlineVariant: dark ? const Color(0xFF2E333C) : const Color(0xFFE1E4EA),
    );
    final rounded = RoundedRectangleBorder(borderRadius: BorderRadius.circular(radiusSmall));
    final text = ThemeData(useMaterial3: true, colorScheme: scheme).textTheme;

    return ThemeData(
      useMaterial3: true,
      colorScheme: scheme,
      brightness: brightness,
      scaffoldBackgroundColor: scheme.surface,
      visualDensity: VisualDensity.standard,
      textTheme: text.copyWith(
        titleLarge: text.titleLarge?.copyWith(fontWeight: FontWeight.w600, letterSpacing: -0.2),
        titleMedium: text.titleMedium?.copyWith(fontWeight: FontWeight.w600),
        labelSmall: text.labelSmall?.copyWith(letterSpacing: 0.6, fontWeight: FontWeight.w600),
      ),
      dividerTheme: DividerThemeData(color: scheme.outlineVariant, space: 1, thickness: 1),
      cardTheme: CardThemeData(
        elevation: 0,
        margin: EdgeInsets.zero,
        color: scheme.surfaceContainerLow,
        shape: RoundedRectangleBorder(
          borderRadius: BorderRadius.circular(radius),
          side: BorderSide(color: scheme.outlineVariant),
        ),
      ),
      inputDecorationTheme: InputDecorationTheme(
        filled: true,
        fillColor: scheme.surfaceContainer,
        isDense: true,
        contentPadding: const EdgeInsets.symmetric(horizontal: 14, vertical: 12),
        border: OutlineInputBorder(borderRadius: BorderRadius.circular(radiusSmall), borderSide: BorderSide.none),
        enabledBorder: OutlineInputBorder(borderRadius: BorderRadius.circular(radiusSmall), borderSide: BorderSide.none),
        focusedBorder: OutlineInputBorder(
          borderRadius: BorderRadius.circular(radiusSmall),
          borderSide: BorderSide(color: scheme.primary, width: 1.5),
        ),
        errorBorder: OutlineInputBorder(
          borderRadius: BorderRadius.circular(radiusSmall),
          borderSide: BorderSide(color: scheme.error),
        ),
        hintStyle: TextStyle(color: scheme.onSurfaceVariant),
        labelStyle: TextStyle(color: scheme.onSurfaceVariant),
      ),
      filledButtonTheme: FilledButtonThemeData(
        style: FilledButton.styleFrom(
          shape: rounded,
          minimumSize: const Size(0, 40),
          padding: const EdgeInsets.symmetric(horizontal: 18),
          textStyle: const TextStyle(fontWeight: FontWeight.w600),
        ),
      ),
      outlinedButtonTheme: OutlinedButtonThemeData(
        style: OutlinedButton.styleFrom(
          shape: rounded,
          minimumSize: const Size(0, 36),
          side: BorderSide(color: scheme.outlineVariant),
        ),
      ),
      textButtonTheme: TextButtonThemeData(
        style: TextButton.styleFrom(shape: rounded, minimumSize: const Size(0, 36)),
      ),
      iconButtonTheme: IconButtonThemeData(
        style: IconButton.styleFrom(
          shape: rounded,
          foregroundColor: scheme.onSurfaceVariant,
          minimumSize: const Size(36, 36),
          iconSize: 20,
        ),
      ),
      listTileTheme: ListTileThemeData(
        shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(radiusSmall)),
        contentPadding: const EdgeInsets.symmetric(horizontal: 14),
      ),
      switchTheme: SwitchThemeData(
        thumbIcon: WidgetStateProperty.resolveWith(
          (s) => Icon(s.contains(WidgetState.selected) ? Icons.check : Icons.close, size: 14),
        ),
      ),
      snackBarTheme: SnackBarThemeData(
        behavior: SnackBarBehavior.floating,
        width: 360,
        shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(radiusSmall)),
      ),
      tooltipTheme: TooltipThemeData(
        waitDuration: const Duration(milliseconds: 400),
        decoration: BoxDecoration(
          color: dark ? const Color(0xFF3A3F49) : const Color(0xFF2B2F36),
          borderRadius: BorderRadius.circular(6),
        ),
        textStyle: const TextStyle(color: Colors.white, fontSize: 12),
      ),
      popupMenuTheme: PopupMenuThemeData(
        color: scheme.surfaceContainerHigh,
        shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(radiusSmall)),
        elevation: 6,
      ),
      progressIndicatorTheme: ProgressIndicatorThemeData(
        linearTrackColor: Colors.transparent,
        color: scheme.primary,
        linearMinHeight: 2,
      ),
      scrollbarTheme: ScrollbarThemeData(
        thickness: WidgetStateProperty.all(6),
        radius: const Radius.circular(3),
        thumbColor: WidgetStateProperty.all(scheme.onSurface.withValues(alpha: 0.18)),
      ),
    );
  }
}
