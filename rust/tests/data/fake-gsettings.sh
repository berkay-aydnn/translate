# Sahte gsettings. S: durum klasörü.
#   "$S/gs<şema> <anahtar>" değerler (yol içindeki / → _)
#   "$S/gslist <şema>"      list-recursively çıktısı
#   $S/gs-lock              varsa bu anahtara yazma yok sayılır;  $S/gs-fail  varsa bu anahtara yazma başarısız
PATH=/usr/bin:/bin
f="$S/gs$(printf '%s %s' "$2" "$3" | tr / _)"
case $1 in
  get) cat "$f" 2>/dev/null || { if [ "$3" = custom-keybindings ]; then echo '@as []'; else echo "''"; fi; } ;;
  list-recursively) cat "$S/gslist $2" 2>/dev/null || exit 1 ;;
  set)
    echo "gsettings $*" >> "$S/log"
    [ -e "$S/gs-fail" ] && [ "$3" = "$(cat "$S/gs-fail")" ] && { rm "$S/gs-fail"; exit 1; }
    [ -e "$S/gs-lock" ] && [ "$3" = "$(cat "$S/gs-lock")" ] && exit 0
    printf '%s\n' "$4" > "$f" ;;
esac
