//! Where the interactive shells of a connection are, read from `/proc` so that
//! nothing is typed into them or added to the server.

/// Must not contain single quotes: it is passed to `sh -c '...'`.
///
/// The command runs under the same `sshd` process as the shells do, so they are
/// its children that have a terminal. A shell started inside one (`bash`, `su`)
/// is followed; any other program in the foreground is not.
const SCRIPT: &str = r#"
[ -r "$R/$$/stat" ] || { echo "@@unsupported"; exit 0; }
s=$$
while [ "$s" -gt 1 ]; do
  case $(cat "$R/$s/comm" 2>/dev/null) in sshd*) break ;; esac
  read -r line < "$R/$s/stat" || exit 0
  set -- ${line##*\) }
  s=$2
done
[ "$s" -gt 1 ] || exit 0
for f in "$R"/[0-9]*/stat; do
  { read -r line < "$f"; } 2>/dev/null || continue
  pid=${f%/stat}; pid=${pid##*/}
  set -- ${line##*\) }
  [ "$2" = "$s" ] && [ "$5" != 0 ] || continue
  started=${20}
  front=$6
  dir=
  case $(cat "$R/$front/comm" 2>/dev/null) in
    sh|bash|zsh|fish|dash|ash|ksh) dir=$(readlink "$R/$front/cwd" 2>/dev/null) ;;
  esac
  [ -n "$dir" ] || dir=$(readlink "$R/$pid/cwd" 2>/dev/null) || continue
  echo "$started $pid $dir"
done
"#;

pub fn command() -> String {
    format!("sh -c 'R=/proc{SCRIPT}'")
}

/// Working directories of the shells, oldest shell first. `None` when the
/// server has no `/proc` to read.
pub fn parse(output: &str) -> Option<Vec<String>> {
    if output.starts_with("@@unsupported") {
        return None;
    }
    let mut shells: Vec<(u64, u32, &str)> = output
        .lines()
        .filter_map(|line| {
            let mut fields = line.splitn(3, ' ');
            Some((
                fields.next()?.parse().ok()?,
                fields.next()?.parse().ok()?,
                fields.next().filter(|dir| dir.starts_with('/'))?,
            ))
        })
        .collect();
    shells.sort();
    Some(
        shells
            .into_iter()
            .map(|(_, _, dir)| dir.to_owned())
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn script_is_safe_to_single_quote() {
        assert!(!SCRIPT.contains('\''));
    }

    #[test]
    fn orders_shells_by_start_time() {
        let output = "900 12 /var/log\n100 40 /home/a b\nnot a line\n";
        assert_eq!(parse(output).unwrap(), ["/home/a b", "/var/log"]);
        assert_eq!(parse("@@unsupported\n"), None);
    }

    /// Runs the script with the real `sh` over an imitation of `/proc`.
    #[cfg(unix)]
    #[test]
    fn finds_the_shells_of_this_connection() {
        let proc = tempfile::tempdir().unwrap();
        // pid, name, parent, terminal, foreground group, start time, directory
        let setup = r#"
add() {
  mkdir -p "$R/$1"
  echo "$2" > "$R/$1/comm"
  echo "$1 (odd ) name) S $3 $1 $1 $4 $5 0 0 0 0 0 0 0 0 0 20 0 1 0 $6 0" > "$R/$1/stat"
  ln -s "$7" "$R/$1/cwd"
}
add $$ sh 500 0 0 9 /tmp
add 500 sshd-session 1 0 0 1 /
add 601 bash 500 34816 601 200 "/srv/app"
add 602 bash 500 34817 700 100 "/root"
add 700 bash 602 34817 700 300 "/var/nested"
add 603 bash 500 34818 701 400 "/opt/build"
add 701 make 603 34818 701 401 "/opt/build/sub"
add 604 sftp-server 500 0 0 50 /
add 800 bash 999 34819 800 10 /elsewhere
"#;
        let output = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(format!("R={}{setup}{SCRIPT}", proc.path().display()))
            .output()
            .unwrap();
        let output = String::from_utf8(output.stdout).unwrap();
        // The nested shell is followed, `make` is not, other people's and
        // terminal-less processes are left out.
        assert_eq!(
            parse(&output).unwrap(),
            ["/var/nested", "/srv/app", "/opt/build"]
        );
    }
}
