# Brasa arranca zsh con ZDOTDIR apuntando aquí para poner su prompt sin tocar
# tus archivos. Lo primero es dejar ZDOTDIR como estaba.
if [[ -n ${BRASA_ZDOTDIR-} ]]; then ZDOTDIR=$BRASA_ZDOTDIR; else unset ZDOTDIR; fi
typeset -g _brasa_clave=${BRASA_CLAVE-}
unset BRASA_ZDOTDIR BRASA_CLAVE
if [[ -o interactive ]]; then
  # Quita el «Last login», lo único que hay en pantalla en este momento. Con
  # «2J» pasaría al historial y volvería a salir al agrandar la ventana.
  print -n '\e[H\e[J'
  _brasa_prompt() {
    # Solo sustituye el prompt de fábrica de macOS; si tienes uno propio, manda.
    precmd_functions=(${precmd_functions:#_brasa_prompt})
    [[ $PS1 == '%n@%m %1~ %# ' ]] || return 0
    setopt prompt_subst
    (( ${+PROMPT_EOL_MARK} )) || PROMPT_EOL_MARK=''
    typeset -g _brasa_rama= _brasa_aire= _brasa_visto= _brasa_corre=
    typeset -gi _brasa_n=0
    # Avisa a Brasa por OSC 52, que lo reconoce por la clave y no lo copia.
    _brasa_avisa() {
      emulate -L zsh
      local abc=ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/
      local s="$_brasa_clave $1" o= a b c
      local -i i n
      while (( $#s % 3 )); do s+=' '; done
      for (( i = 1; i <= $#s; i += 3 )); do
        a=$s[i] b=$s[i+1] c=$s[i+2]
        n=$(( #a * 65536 + #b * 256 + #c ))
        o+=$abc[n/262144+1]$abc[n/4096%64+1]$abc[n/64%64+1]$abc[n%64+1]
      done
      print -rn -- $'\e]52;c;'$o$'\a'
    }
    _brasa_antes() {
      _brasa_corre=1
      # Tras limpiar la pantalla, el prompt empieza arriba del todo.
      [[ $1 == (clear|reset) ]] && _brasa_visto=
      _brasa_avisa "inicio $_brasa_n ${#${1//[^$'\n']/}}"
    }
    _brasa_despues() {
      local salida=$?
      [[ -n $_brasa_corre ]] && _brasa_avisa "fin $_brasa_n $salida"
      _brasa_corre=
      (( ++_brasa_n ))
      _brasa_rama=$(git symbolic-ref --quiet --short HEAD 2>/dev/null)
      # Una línea en blanco separa cada comando, salvo antes del primero.
      _brasa_aire=${_brasa_visto:+$'\n'} _brasa_visto=1
    }
    preexec_functions+=(_brasa_antes)
    precmd_functions+=(_brasa_despues)
    _brasa_despues
    # Los enlaces «brasa:» no se ven: marcan dónde empieza cada bloque.
    local marca=$'%{\e]8;;brasa:${_brasa_clave}:' cierra=$'%{\e]8;;\a%}'
    PS1='${_brasa_aire}'$marca$'p:${_brasa_n}\a%}''%F{8}%~${_brasa_rama:+  ${_brasa_rama//\%/%%}}%f'$cierra$'\n'
    PS1+=$marca$'c:${_brasa_n}\a%}''%F{#f0643c}❯%f'$cierra' '
  }
  precmd_functions+=(_brasa_prompt)
fi
[[ -f ${ZDOTDIR:-$HOME}/.zshenv ]] && source ${ZDOTDIR:-$HOME}/.zshenv
