#!/bin/bash
# Publish artifacts from one successful candidate run, or resume its draft.
set -eu -o pipefail
sha=$1
version=$(sed -n '1p' candidate/source)
previous=$(sed -n '3p' candidate/source)
tag=v$version
repo="repos/$GITHUB_REPOSITORY"
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]
[ "$sha" = "$(sed -n '2p' candidate/source)" ]
[ "$version" = "$(.github/release/version.sh "$sha")" ]
[ -s candidate/notes.md ]
(cd dist && sha256sum -c ../candidate/assets.sha256)
assets=()
for target in x86_64-unknown-linux-gnu aarch64-unknown-linux-gnu aarch64-apple-darwin; do
  name="mote-$tag-$target.tar.gz"
  (cd dist && [ -s "$name" ] && [ "$(cut -d ' ' -f 3 "$name.sha256")" = "$name" ] && sha256sum -c "$name.sha256")
  assets+=("dist/$name" "dist/$name.sha256")
done

release=$(gh api --paginate "$repo/releases" --jq ".[] | select(.tag_name == \"$tag\") | [.draft, .target_commitish] | @tsv")
check_tag() {
  git ls-remote origin "refs/tags/$tag" "refs/tags/$tag^{}" | tail -n 1 | cut -f 1
}
tag_sha=$(check_tag)
if [[ "$release" == false$'\t'* ]]; then
  [ "$tag_sha" = "$sha" ]
  echo "$tag is already published at $sha."
  exit 0
fi
[ -z "$tag_sha" ] || [ "$tag_sha" = "$sha" ]
[ "$previous" = "$(.github/release/previous.sh "$tag")" ]
if [ -n "$previous" ]; then
  [ "$(printf '%s\n' "$previous" "$tag" | sort -V | tail -n 1)" = "$tag" ]
  [ "$previous" != "$tag" ]
fi

check_branch() {
  branch_sha=$(git ls-remote origin "refs/heads/release/$version" | cut -f 1)
  if [ "$branch_sha" != "$sha" ]; then
    echo "release/$version no longer points to $sha. Choose its latest passing candidate." >&2
    exit 1
  fi
}
check_branch
if [ -z "$release" ]; then
  gh release create "$tag" --draft --target "$sha" --title "Mote $version" --notes-file candidate/notes.md
elif [ "$release" != "true"$'\t'"$sha" ]; then
  echo "The draft for $tag targets another commit." >&2
  exit 1
fi
gh release upload "$tag" --clobber "${assets[@]}"
check_branch
gh release edit "$tag" --draft=false --latest
[ "$(check_tag)" = "$sha" ]
