# Batch-converts AsciiDoc inputs to embedded HTML with Asciidoctor.
# Usage: ruby rb_convert.rb <manifest> <outdir> [start]
# A forked worker handles inputs. The parent watches a progress file and
# kills the worker when one input runs longer than LIMIT seconds or the
# worker dies, records that input, and restarts at the next one.
require_relative 'rb_env'
require 'fileutils'
require 'stringio'

LIMIT = 10
manifest, outdir, start = ARGV
FileUtils.mkdir_p outdir
paths = File.readlines(manifest, chomp: true)
start = start.to_i
progress = "#{outdir}/_progress"
while start < paths.size
  File.write(progress, start.to_s)
  pid = fork do
    Process.setrlimit(Process::RLIMIT_AS, 1536 * 1024 * 1024)
    (start...paths.size).each do |i|
      path = paths[i]
      File.write(progress, i.to_s)
      next if path.empty?
      begin
        src = File.read(path, mode: 'r:UTF-8')
        log = StringIO.new
        logger = Logger.new(log)
        logger.formatter = proc { |sev, _, _, msg| "#{sev}: #{msg.is_a?(String) ? msg : (msg[:text] rescue msg.inspect)}\n" }
        html = Asciidoctor.convert(src, safe: :secure, standalone: false, logger: logger)
        File.write("#{outdir}/#{i}.html", html.to_s)
        File.write("#{outdir}/#{i}.warn", log.string)
      rescue NoMemoryError, SystemStackError => e
        File.write("#{outdir}/#{i}.html", "EXCEPTION: #{e.class}\n")
        exit! 3
      rescue Exception => e
        File.write("#{outdir}/#{i}.html", "EXCEPTION: #{e.class}: #{e.message[0, 200]}\n")
      end
    end
    File.write(progress, paths.size.to_s)
    exit! 0
  end
  last = -1
  since = Time.now
  status = nil
  loop do
    done = Process.wait(pid, Process::WNOHANG)
    if done
      status = $?
      break
    end
    cur = (File.read(progress).to_i rescue last)
    if cur != last
      last = cur
      since = Time.now
    elsif Time.now - since > LIMIT
      Process.kill('KILL', pid)
      Process.wait(pid)
      status = :timeout
      break
    end
    sleep 0.1
  end
  break if status != :timeout && status.success?
  died_at = File.read(progress).to_i
  break if died_at >= paths.size
  unless File.exist?("#{outdir}/#{died_at}.html")
    File.write("#{outdir}/#{died_at}.html", "EXCEPTION: #{status == :timeout ? 'timeout' : 'worker died'}\n")
  end
  start = died_at + 1
end
