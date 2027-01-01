<?php

use Illuminate\Database\Migrations\Migration;
use Illuminate\Database\Schema\Blueprint;
use Illuminate\Support\Facades\Schema;

return new class extends Migration
{
    public function up(): void
    {
        Schema::table('copy_jobs', function (Blueprint $table) {
            $table->dropColumn('colour');
        });
    }

    public function down(): void
    {
        Schema::table('copy_jobs', function (Blueprint $table) {
            $table->string('colour')->nullable();
            $table->string('ink')->nullable();
        });
    }
};
