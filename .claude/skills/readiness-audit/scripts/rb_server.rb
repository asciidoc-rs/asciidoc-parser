# Line-protocol server used by the Python scripts.
# Request:  one JSON line {"src": "...", "safe": "secure", "standalone": false}
# Reply:    one JSON line {"html": "..."}
require_relative 'rb_env'
require 'timeout'
$stdout.sync = true
nulllog = Logger.new(File::NULL)
while (line = $stdin.gets)
  req = JSON.parse(line)
  begin
    html = Timeout.timeout(8) do
      Asciidoctor.convert(req['src'], safe: (req['safe'] || 'secure').to_sym,
                          standalone: req['standalone'] ? true : false, logger: nulllog)
    end
  rescue Exception => e # rubocop:disable Lint/RescueException
    html = "EXCEPTION: #{e.class}"
  end
  puts JSON.generate({ 'html' => html.to_s })
end
