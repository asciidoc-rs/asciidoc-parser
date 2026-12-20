# Loads exactly one Asciidoctor release, even when several versions of the gem are
# installed: the one recorded in audit.json, or the one named in AUDIT_RB_VERSION
# (asciidoctor_changes.py sets that to compare two releases with each other).
require 'json'
cfg = JSON.parse(File.read(File.join(__dir__, 'audit.json')))
want = ENV['AUDIT_RB_VERSION'].to_s.empty? ? cfg['asciidoctor_version'] : ENV['AUDIT_RB_VERSION']
gem 'asciidoctor', "= #{want}"
require 'asciidoctor'
require 'logger'
