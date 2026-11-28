package szdeob.fixtures;

public final class Calculator {
    private static int checks;
    private final String input;
    private int position;

    private Calculator(String input) {
        if (input == null) {
            throw new IllegalArgumentException("null expression");
        }
        this.input = input;
    }

    public static double evaluate(String input) {
        Calculator parser = new Calculator(input);
        double result = parser.expression();
        parser.skipWhitespace();
        if (parser.position != parser.input.length()) {
            throw new IllegalArgumentException("unexpected trailing input");
        }
        return result;
    }

    private double expression() {
        double result = term();
        while (true) {
            skipWhitespace();
            if (consume('+')) {
                result += term();
            } else if (consume('-')) {
                result -= term();
            } else {
                return result;
            }
        }
    }

    private double term() {
        double result = unary();
        while (true) {
            skipWhitespace();
            if (position == input.length()) {
                return result;
            }
            char operation = input.charAt(position);
            if (operation != '*' && operation != '/' && operation != '%') {
                return result;
            }
            position++;
            double operand = unary();
            switch (operation) {
                case '*':
                    result *= operand;
                    break;
                case '/':
                    if (operand == 0.0) {
                        throw new ArithmeticException("division by zero");
                    }
                    result /= operand;
                    break;
                case '%':
                    if (operand == 0.0) {
                        throw new ArithmeticException("remainder by zero");
                    }
                    result %= operand;
                    break;
                default:
                    throw new AssertionError("unknown operation");
            }
        }
    }

    private double unary() {
        skipWhitespace();
        if (consume('+')) {
            return unary();
        }
        if (consume('-')) {
            return -unary();
        }
        if (consume('(')) {
            double result = expression();
            skipWhitespace();
            if (!consume(')')) {
                throw new IllegalArgumentException("missing closing parenthesis");
            }
            return result;
        }
        return number();
    }

    private double number() {
        int start = position;
        int digits = 0;
        boolean dot = false;
        while (position < input.length()) {
            char character = input.charAt(position);
            if (character >= '0' && character <= '9') {
                digits++;
            } else if (character == '.' && !dot) {
                dot = true;
            } else {
                break;
            }
            position++;
        }
        if (digits == 0) {
            throw new IllegalArgumentException("expected decimal number");
        }
        return Double.parseDouble(input.substring(start, position));
    }

    private boolean consume(char character) {
        if (position < input.length() && input.charAt(position) == character) {
            position++;
            return true;
        }
        return false;
    }

    private void skipWhitespace() {
        while (position < input.length() && Character.isWhitespace(input.charAt(position))) {
            position++;
        }
    }

    private static int intEdge(int value) {
        return ((value + 1) >> 31) ^ (value >>> 31);
    }

    private static long longEdge(long value) {
        return (value / -1L) ^ (value << 64);
    }

    private static float floatEdge(float value) {
        return value / -0.0f;
    }

    private static double doubleEdge(double value) {
        return value / -0.0;
    }

    private static void require(boolean condition) {
        checks++;
        if (!condition) {
            throw new AssertionError(Integer.valueOf(checks));
        }
    }

    private static void expectInvalid(String expression) {
        try {
            evaluate(expression);
        } catch (IllegalArgumentException expected) {
            return;
        }
        throw new AssertionError("invalid expression accepted");
    }

    private static void expectZeroDivision(String expression) {
        try {
            evaluate(expression);
        } catch (ArithmeticException expected) {
            return;
        }
        throw new AssertionError("division by zero accepted");
    }

    public static int value() {
        checks = 0;
        String[] expressions = {
            "6 * 7", "2 + 3 * 4", "(2 + 3) * 4", "-(-5) + +2",
            " 10 / (2 + 3) ", "17 % 5", ".5 + 1.25", "8 / 2 * 2",
            "10 - 3 - 2", "2 * -(3 + 4)", "1. + .25", "\t3\n + 4\r"
        };
        double[] expected = {42, 14, 20, 7, 2, 2, 1.75, 8, 5, -14, 1.25, 7};
        for (int index = 0; index < expressions.length; index++) {
            require(evaluate(expressions[index]) == expected[index]);
        }

        String[] invalid = {"", " ", ".", "1..2", "2 3", "()", "(2 + 3", "2)", "2 +", "*3", "a", "1e2"};
        for (String expression : invalid) {
            expectInvalid(expression);
        }
        expectInvalid(null);
        expectZeroDivision("1 / 0");
        expectZeroDivision("1 % -0");
        expectZeroDivision("1 / (3 - 3)");

        require(intEdge(Integer.MAX_VALUE) == -1);
        require(intEdge(Integer.MIN_VALUE) == -2);
        require(longEdge(Long.MIN_VALUE) == 0L);
        require(Float.isNaN(floatEdge(0.0f)));
        require(floatEdge(1.0f) == Float.NEGATIVE_INFINITY);
        require(Double.isNaN(doubleEdge(0.0)));
        require(doubleEdge(1.0) == Double.NEGATIVE_INFINITY);
        require(Float.floatToRawIntBits(-0.0f) == Integer.MIN_VALUE);
        require(Double.doubleToRawLongBits(-0.0) == Long.MIN_VALUE);
        return 42;
    }

    public static void main(String[] args) {
        System.out.println(value());
    }
}
