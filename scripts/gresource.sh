#!/bin/sh
# Writes data/resources.gresource.xml: the CSS and every bundled icon.
cd "$(dirname "$0")/.."
{
echo '<?xml version="1.0" encoding="UTF-8"?>'
echo '<gresources>'
echo '  <gresource prefix="/com/vknxworks/FilesCtrl">'
for f in style.css theme-light.css theme-dark.css; do echo "    <file alias=\"$f\">$f</file>"; done
for f in $(cd data && ls icons/scalable/actions/*.svg); do echo "    <file alias=\"$f\">$f</file>"; done
echo '  </gresource>'
echo '</gresources>'
} > data/resources.gresource.xml
