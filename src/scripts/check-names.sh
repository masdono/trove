#!/usr/bin/env bash
# Fails if "redis" occurs in a tracked path, or in text that allowed-names.txt does not allow.
# allowed-names.txt: path pattern <tab> text pattern, both Perl regular expressions.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
git ls-files -z | perl -0 -ne '
  BEGIN {
    %skip = map { $_ => 1 } qw(src/scripts/check-names.sh src/scripts/allowed-names.txt
                               src/contract/commands-7.2.17.json);
    local $/ = "\n";
    open my $f, "<", "src/scripts/allowed-names.txt" or die "allowed-names.txt: $!";
    while (<$f>) {
      chomp; next if /^(#|$)/;
      my ($path, $text) = split /\t/, $_, 2;
      die "allowed-names.txt:$.: no tab\n" unless defined $text;
      push @rules, [qr/\A(?:$path)\z/, qr/$text/];
    }
  }
  chomp; my $file = $_;
  next if $file =~ m{^docs/superpowers/};
  if ($file =~ /redis/i) { print "$file\n"; $bad = 1 }
  if (-l $file) { my $to = readlink $file; if ($to =~ /redis/i) { print "$file: link to $to\n"; $bad = 1 } next }
  next if $skip{$file} || !-f $file;
  my @use = map { $_->[1] } grep { $file =~ $_->[0] } @rules;
  local $/ = "\n";
  open my $f, "<", $file or die "$file: $!";
  while (my $line = <$f>) {
    next unless $line =~ /redis/i;
    my @ok;
    for my $re (@use) {
      while ($line =~ /(?<![A-Za-z0-9_\x80-\xff-])$re(?![A-Za-z0-9_\x80-\xff-])/g) { push @ok, [$-[0], $+[0]] }
    }
    while ($line =~ /redis/gi) {
      my ($from, $to) = ($-[0], $+[0]);
      next if grep { $_->[0] <= $from && $to <= $_->[1] } @ok;
      chomp(my $text = $line); print "$file:$.:$text\n"; $bad = 1; last;
    }
  }
  END { $? = 1 if $bad }
'
