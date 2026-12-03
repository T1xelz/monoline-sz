package sz.remapper

import picocli.CommandLine
import picocli.CommandLine.Command
import sz.remapper.cli.MapCommand
import sz.remapper.cli.QueryCommand
import kotlin.system.exitProcess

@Command(
    name = "remapper",
    mixinStandardHelpOptions = true,
    version = ["remapper 0.1.0"],
    description = ["Finds obfuscated STALZONE classes and members by behaviour."],
    subcommands = [MapCommand::class, QueryCommand::class],
)
class RemapperCommand : Runnable {
    override fun run() {
        CommandLine(this).usage(System.out)
    }
}

fun main(args: Array<String>) {
    exitProcess(CommandLine(RemapperCommand()).execute(*args))
}
