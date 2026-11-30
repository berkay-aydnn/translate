# Sahte busctl: KGlobalAccel'in kısa taklidi. S: durum klasörü.
#   $S/log            yapılan çağrılar (JSON bayrağı olmadan)
#   $S/kga/<bileşen>  atanmış Qt kodları (bir satırda); dosya varsa bileşen kayıtlıdır
#   $S/foreign        "kod|eylem|bileşen|uygulama" satırları
#   $S/after-set      setShortcutKeys'ten hemen sonra foreign'e eklenir (yarış)
#   $S/refuse         varsa setShortcutKeys yeni tuşu kabul etmez
#   $S/down           varsa hizmete ulaşılamaz
PATH=/usr/bin:/bin
mkdir -p "$S/kga"
echo "busctl $*" >> "$S/log"
[ -e "$S/down" ] && exit 1
while [ $# -gt 0 ] && [ "$1" != call ]; do shift; done
shift 4
method=$1; shift
keys() {
  r=; for k in $(cat "$S/kga/$1" 2>/dev/null); do r="$r${r:+,}[[$k,0,0,0]]"; done
  echo "{\"type\":\"a(ai)\",\"data\":[[$r]]}"
}
case $method in
  shortcutKeys) keys "$3" ;;
  doRegister) touch "$S/kga/$3" ;;
  unregister) rm -f "$S/kga/$2"; echo '{"type":"b","data":[true]}' ;;
  allMainComponents)
    r=; for f in "$S"/kga/*; do [ -e "$f" ] && r="$r${r:+,}[\"$(basename "$f")\",\"\",\"\",\"\"]"; done
    for c in $(cut -d'|' -f3 "$S/foreign" 2>/dev/null); do r="$r${r:+,}[\"$c\",\"\",\"\",\"\"]"; done
    echo "{\"type\":\"aas\",\"data\":[[$r]]}" ;;
  globalShortcutsByKey)
    code=$3; r=
    if [ "$4" = 0 ]; then
      for f in "$S"/kga/*; do
        [ -e "$f" ] && grep -qw "$code" "$f" && r="$r${r:+,}[\"_launch\",\"\",\"$(basename "$f")\",\"\",\"default\",\"\",[$code],[]]"
      done
      while IFS='|' read -r c action component app; do
        [ "$c" = "$code" ] && r="$r${r:+,}[\"x\",\"$action\",\"$component\",\"$app\",\"default\",\"\",[$code],[]]"
      done < "$(if [ -e "$S/foreign" ]; then echo "$S/foreign"; else echo /dev/null; fi)"
    fi
    echo "{\"type\":\"a(ssssssaiai)\",\"data\":[[$r]]}" ;;
  setShortcutKeys)
    # asa(ai)u 4 bileşen eylem ad ad SAYI (uzunluk tuş...)... bayrak
    component=$3; n=$7; shift 7
    new=; i=0
    while [ $i -lt "$n" ]; do new="$new $2"; shift $(($1 + 1)); i=$((i + 1)); done
    # SetPresent|NoAutoloading olmadan var olan kısayol değişmez.
    if [ "$1" = 6 ]; then
      for k in $new; do grep -q "^$k|" "$S/foreign" 2>/dev/null && new=; done
      [ -e "$S/refuse" ] && [ "$(echo $new)" = "$(cat "$S/refuse")" ] && new=
      echo $new > "$S/kga/$component"
      if [ -e "$S/after-set" ]; then cat "$S/after-set" >> "$S/foreign"; rm "$S/after-set"; fi
    fi
    keys "$component" ;;
  *) exit 1 ;;
esac
