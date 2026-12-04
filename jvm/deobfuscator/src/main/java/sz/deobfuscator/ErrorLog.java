package sz.deobfuscator;

import java.util.ArrayList;
import java.util.Collections;
import java.util.List;

import org.apache.logging.log4j.Level;
import org.apache.logging.log4j.LogManager;
import org.apache.logging.log4j.core.LogEvent;
import org.apache.logging.log4j.core.LoggerContext;
import org.apache.logging.log4j.core.appender.AbstractAppender;
import org.apache.logging.log4j.core.config.Configuration;
import org.apache.logging.log4j.core.config.Property;

/**
 * Every error narumi logs, kept so that it can fail the run.
 *
 * narumi only logs some failures and goes on: a class it cannot write is saved
 * as it was before ("Could not save class, saving original class instead"), a
 * transformer that throws loses its changes, a class it cannot read becomes a
 * plain file. Each of these is an error-level log message, so collecting them
 * turns silent fallbacks into failures with the class named.
 */
final class ErrorLog {
    /**
     * One collector per process: log4j keeps appenders by name, so a second one
     * with the same name would be dropped silently and see nothing.
     */
    private static ErrorLog installed;

    private final List<String> errors = Collections.synchronizedList(new ArrayList<>());

    private ErrorLog() {
    }

    /** Collect error-level messages of every logger from now on; earlier ones are forgotten. */
    static synchronized ErrorLog install() {
        if (installed != null) {
            installed.errors.clear();
            return installed;
        }

        ErrorLog log = new ErrorLog();
        installed = log;

        LoggerContext context = (LoggerContext) LogManager.getContext(false);
        Configuration configuration = context.getConfiguration();

        AbstractAppender collector = new AbstractAppender("sz-errors", null, null, true, Property.EMPTY_ARRAY) {
            @Override
            public void append(LogEvent event) {
                String message = event.getMessage().getFormattedMessage();
                Throwable thrown = event.getThrown();
                log.errors.add(thrown == null ? message : message + ": " + thrown);
            }
        };
        collector.start();

        configuration.addAppender(collector);
        configuration.getRootLogger().addAppender(collector, Level.ERROR, null);
        context.updateLoggers();

        return log;
    }

    List<String> errors() {
        synchronized (errors) {
            return List.copyOf(errors);
        }
    }
}
